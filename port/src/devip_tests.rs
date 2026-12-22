//! Host tests for devip and smoltcp. Scripted devices capture wire bytes;
//! the wake log and clock exercise one-shot wakers, `poll_at` deadlines,
//! accept-pool demux and stack debt without relying on periodic polling.
//!
//! - STUB HOOKS over test-module statics, registered ONCE per process via a
//!   std::sync::Once (the seam's set_hooks/set_clock assert-once, and every
//!   unit test in the crate shares one test binary).
//! - The stub clock is ADVANCEABLE (`TEST_TICKS`) — the deadline pins move
//!   time explicitly instead of sleeping (deterministic; 1 tick = 1 ms).
//! - The stateful pins SERIALIZE on `SEAM_TEST_LOCK` (the rust test harness
//!   is multi-threaded; the seam's statics are process-global) and each
//!   installs a FRESH scripted stack (`install_test_stack` resets the
//!   deadline/debt/wake sets).
//! - Wire packets use smoltcp's `wire` codecs.
//!   Sequence numbers are NEVER hardcoded: the pins parse the seam's own
//!   captured SYN to learn the local ISN.

use std::sync::Mutex;
use std::sync::Once;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use smoltcp::iface::SocketHandle;
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::socket::tcp;
use smoltcp::socket::udp;
use smoltcp::socket::udp::UdpMetadata;
use smoltcp::storage::PacketBuffer;
use smoltcp::storage::PacketMetadata;
use smoltcp::wire::IpAddress;
use smoltcp::wire::IpCidr;
use smoltcp::wire::IpEndpoint;
use smoltcp::wire::IpListenEndpoint;
use smoltcp::wire::IpProtocol;
use smoltcp::wire::Ipv4Address;
use smoltcp::wire::Ipv6Address;
use smoltcp::wire::Ipv6Cidr;
use smoltcp::wire::Ipv6Packet;
use smoltcp::wire::Ipv6Repr;
use smoltcp::wire::Ipv4Cidr;
use smoltcp::wire::Ipv4Packet;
use smoltcp::wire::Ipv4Repr;
use smoltcp::wire::TcpControl;
use smoltcp::wire::TcpPacket;
use smoltcp::wire::TcpRepr;
use smoltcp::wire::TcpSeqNumber;
use smoltcp::wire::UdpPacket;
use smoltcp::wire::UdpRepr;

use crate::devip::phyadapt::ScriptedDev;
use crate::devip::stack::{self, StackCore};
use crate::devip_waker::{self, WakeSlot};

// ---------------------------------------------------------------------------
// The stub hooks (the devpipe/devether shape: {current, block, wake}) and
// the advanceable stub clock.
// ---------------------------------------------------------------------------

/// The fixed pid the pins register (WaitSet.register silently drops pid 0).
const STUB_PID: u64 = 42;
/// A second pid for the direction-distinguishing waker pin.
const STUB_PID_TX: u64 = 43;

/// The wake hook's record: every pid the seam woke, in wake order.
static WAKE_LOG: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Count parks so scripted TCP replies can be checked against actual blocking.
static BLOCK_COUNT: AtomicU64 = AtomicU64::new(0);
/// The advanceable stub clock (1 tick = 1 ms).
static TEST_TICKS: AtomicU64 = AtomicU64::new(0);
/// Serializes the stateful pins (process-global seam statics).
static SEAM_TEST_LOCK: Mutex<()> = Mutex::new(());
static HOOKS_ONCE: Once = Once::new();
/// The note probe's answer (a pin posts a note by setting it).
static NOTE_PENDING: AtomicBool = AtomicBool::new(false);
/// Post the note at the next park (a fallback that ends a read which parks again).
static NOTE_ON_NEXT_BLOCK: AtomicBool = AtomicBool::new(false);

/// The wakee slots the pins register from (statics — the waker bridge's
/// never-outlives-the-conv invariant made mechanical).
static SLOT_RX: WakeSlot = WakeSlot::new();
static SLOT_TX: WakeSlot = WakeSlot::new();

fn stub_current() -> u64 {
    STUB_PID
}

fn stub_block() {
    // The scripted TCP peer answers from inside the park. The
    // one-shot ON_BLOCK action fires first (the SYN-ACK/RST/hangup the
    // path is waiting for), then the standing BLOCK_RELAY loops new
    // captures back as RX (the full-exchange pin's handshake + data legs
    // complete inside the real blocking paths).  Both run with no seam
    // locks held (the block paths drop everything before blocking).
    BLOCK_COUNT.fetch_add(1, Ordering::Relaxed);
    assert!(!NOTE_PENDING.load(Ordering::Relaxed), "blocked with a note pending");
    if NOTE_ON_NEXT_BLOCK.swap(false, Ordering::Relaxed) {
        NOTE_PENDING.store(true, Ordering::Relaxed);
    }
    if let Some(act) = ON_BLOCK.lock().unwrap_or_else(|e| e.into_inner()).take() {
        act();
    }
    if BLOCK_RELAY.load(Ordering::Relaxed) {
        relay_new_tx();
    }
    std::thread::yield_now();
}

fn stub_block_timeout(ms: u64) {
    stub_block();
    TEST_TICKS.fetch_add(ms.max(1), Ordering::Relaxed);
}

fn stub_wake(pids: &[u64]) {
    WAKE_LOG.lock().unwrap().extend_from_slice(pids);
}

fn stub_ticks() -> u64 {
    TEST_TICKS.load(Ordering::Relaxed)
}

fn set_ticks(t: u64) {
    TEST_TICKS.store(t, Ordering::Relaxed);
}

fn take_wake_log() -> Vec<u64> {
    std::mem::take(&mut *WAKE_LOG.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The block hook's invocation count (see BLOCK_COUNT).
fn block_count() -> u64 {
    BLOCK_COUNT.load(Ordering::Relaxed)
}

/// Register the stub hooks + clock exactly once per process.
fn ensure_hooks() {
    HOOKS_ONCE.call_once(|| {
        stack::set_clock(stub_ticks);
        stack::set_hooks(stack::DevipHooks {
            current: stub_current,
            block: stub_block,
            block_timeout: stub_block_timeout,
            wake: stub_wake,
            note_pending: || NOTE_PENDING.load(Ordering::Relaxed),
        });
    });
}

/// Install a FRESH scripted stack with the clock at 0 and a clean wake log.
/// Returns the guard serializing this pin against the others.  Poison-tolerant:
/// a panicking pin must not cascade PoisonError into its siblings — the fresh
/// install below resets the whole seam state anyway.
fn fresh_scripted_stack() -> std::sync::MutexGuard<'static, ()> {
    let guard = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    RELAYED.store(0, Ordering::Relaxed);
    BLOCK_RELAY.store(false, Ordering::Relaxed);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    NOTE_ON_NEXT_BLOCK.store(false, Ordering::Relaxed);
    // Clear unused one-shot actions so a later test cannot inherit them.
    *ON_BLOCK.lock().unwrap_or_else(|e| e.into_inner()) = None;
    stack::install_test_stack(StackCore::new_scripted(ScriptedDev::new()));
    guard
}

// ---------------------------------------------------------------------------
// Wire crafting/parsing (smoltcp's own codecs — never hand-rolled bytes).
// ScriptedDev is Medium::Ip: frames are bare IPv4 packets.
// ---------------------------------------------------------------------------

/// The scripted guest address (the iface under test) and peer.
const GUEST: Ipv4Address = Ipv4Address::new(10, 0, 0, 1);
const PEER: Ipv4Address = Ipv4Address::new(10, 0, 0, 2);
/// The scripted second peer (the accept-pool demux's second SYN).
const PEER2: Ipv4Address = Ipv4Address::new(10, 0, 0, 3);
/// The scripted DHCP server (the slirp shape).
const DHCP_SERVER: Ipv4Address = Ipv4Address::new(10, 0, 2, 2);

/// A parsed TCP leg of a captured/scripted frame (the fields the pins
/// assert on).
struct TcpLeg {
    src: Ipv4Address,
    dst: Ipv4Address,
    sport: u16,
    dport: u16,
    seq: i32,
    ack: Option<i32>,
    syn: bool,
    fin: bool,
    rst: bool,
    payload: Vec<u8>,
}

/// Craft a bare-IPv4 UDP datagram with valid checksums.
fn udp4_frame(src: Ipv4Address, dst: Ipv4Address, sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = alloc_vec(20 + 8 + payload.len());
    {
        let mut ip = Ipv4Packet::new_unchecked(&mut bytes);
        Ipv4Repr {
            src_addr: src,
            dst_addr: dst,
            next_header: IpProtocol::Udp,
            payload_len: 8 + payload.len(),
            hop_limit: 64,
        }
        .emit(&mut ip, &ChecksumCapabilities::default());
    }
    let ip_payload_range = 20..20 + 8 + payload.len();
    let mut udp = UdpPacket::new_unchecked(&mut bytes[ip_payload_range]);
    UdpRepr { src_port: sport, dst_port: dport }.emit(
        &mut udp,
        &IpAddress::Ipv4(src),
        &IpAddress::Ipv4(dst),
        payload.len(),
        |b| b.copy_from_slice(payload),
        &ChecksumCapabilities::default(),
    );
    bytes
}

/// Craft a bare-IPv4 TCP segment with valid checksums (no options — the
/// pins' scripted peer speaks minimal TCP; smoltcp tolerates missing MSS/TS
/// on the SYN-ACK, the same as its own test suite's segments).
fn tcp4_frame(
    src: Ipv4Address,
    dst: Ipv4Address,
    sport: u16,
    dport: u16,
    seq: i32,
    ack: Option<i32>,
    control: TcpControl,
    payload: &[u8],
) -> Vec<u8> {
    let repr = TcpRepr {
        src_port: sport,
        dst_port: dport,
        control,
        seq_number: TcpSeqNumber(seq),
        ack_number: ack.map(TcpSeqNumber),
        window_len: 65535,
        window_scale: None,
        max_seg_size: None,
        sack_permitted: false,
        sack_ranges: [None, None, None],
        timestamp: None,
        payload,
    };
    let mut bytes = alloc_vec(20 + repr.buffer_len());
    {
        let mut ip = Ipv4Packet::new_unchecked(&mut bytes);
        Ipv4Repr {
            src_addr: src,
            dst_addr: dst,
            next_header: IpProtocol::Tcp,
            payload_len: repr.buffer_len(),
            hop_limit: 64,
        }
        .emit(&mut ip, &ChecksumCapabilities::default());
    }
    let total = 20 + repr.buffer_len();
    let mut tcp = TcpPacket::new_unchecked(&mut bytes[20..total]);
    repr.emit(
        &mut tcp,
        &IpAddress::Ipv4(src),
        &IpAddress::Ipv4(dst),
        &ChecksumCapabilities::default(),
    );
    bytes
}

/// Parse the TCP leg of a captured bare-IPv4 frame (panics loudly on a
/// non-TCP or malformed frame — a pin's parse failure IS the failure).
fn parse_tcp4(frame: &[u8]) -> TcpLeg {
    let ip = Ipv4Packet::new_checked(frame).expect("pin: ip parse");
    let tcp = TcpPacket::new_checked(ip.payload()).expect("pin: tcp parse");
    TcpLeg {
        src: ip.src_addr(),
        dst: ip.dst_addr(),
        sport: tcp.src_port(),
        dport: tcp.dst_port(),
        seq: tcp.seq_number().0,
        ack: if tcp.ack() { Some(tcp.ack_number().0) } else { None },
        syn: tcp.syn(),
        fin: tcp.fin(),
        rst: tcp.rst(),
        payload: tcp.payload().to_vec(),
    }
}

/// Parse the UDP leg of a captured bare-IPv4 frame.
fn parse_udp4(frame: &[u8]) -> (Ipv4Address, Ipv4Address, u16, u16, Vec<u8>) {
    let ip = Ipv4Packet::new_checked(frame).expect("pin: ip parse");
    let udp = UdpPacket::new_checked(ip.payload()).expect("pin: udp parse");
    (
        ip.src_addr(),
        ip.dst_addr(),
        udp.src_port(),
        udp.dst_port(),
        udp.payload().to_vec(),
    )
}

fn alloc_vec(n: usize) -> Vec<u8> {
    std::vec![0u8; n]
}

// ---------------------------------------------------------------------------
// Shared seam surgery helpers (each enters the real STACK cell, does its
// work, and drops — drives happen only with the guard dropped, because the
// REAL drive_stack enters the cell itself).
// ---------------------------------------------------------------------------

/// Assign the guest address to the scripted interface.
fn set_guest_addr() {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    core.iface.update_ip_addrs(|addrs| {
        addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(GUEST, 24))).expect("pin: addr fits");
    });
}

/// Add a TCP socket (2048/2048 buffers, hop limit 255 per contract §12.8)
/// and return its handle.
fn add_tcp_socket() -> SocketHandle {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    let mut s = tcp::Socket::new(
        tcp::SocketBuffer::new(std::vec![0; 2048]),
        tcp::SocketBuffer::new(std::vec![0; 2048]),
    );
    s.set_hop_limit(Some(255));
    core.sockets.add(s)
}

/// The captured TX frame count.
fn tx_count() -> usize {
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin: stack installed");
    core.dev_scripted().tx_log.len()
}

/// Parse the n-th captured TX frame as TCP.
fn tx_tcp(n: usize) -> TcpLeg {
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin: stack installed");
    let frame = &core.dev_scripted().tx_log[n];
    parse_tcp4(frame)
}

/// Push a scripted inbound frame.
fn push_rx(frame: Vec<u8>) {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    core.dev_scripted_mut().push_rx(frame);
}

/// Register the RX waker on a TCP socket (the conv's arm-before-register
/// discipline: the slot is armed BEFORE the waker is registered).
fn register_rx_tcp(handle: SocketHandle) {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    SLOT_RX.arm(STUB_PID, stack::NO_CONV);
    core.sockets
        .get_mut::<tcp::Socket>(handle)
        .register_recv_waker(&devip_waker::waker_for(&SLOT_RX));
}

/// Register the RX waker on a UDP socket.
fn register_rx_udp(handle: SocketHandle) {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    SLOT_RX.arm(STUB_PID, stack::NO_CONV);
    core.sockets
        .get_mut::<udp::Socket>(handle)
        .register_recv_waker(&devip_waker::waker_for(&SLOT_RX));
}

/// Register the TX waker on a TCP socket.
fn register_tx_tcp(handle: SocketHandle) {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    SLOT_TX.arm(STUB_PID_TX, stack::NO_CONV);
    core.sockets
        .get_mut::<tcp::Socket>(handle)
        .register_send_waker(&devip_waker::waker_for(&SLOT_TX));
}

/// Establish a scripted TCP connection: connect → SYN captured → scripted
/// SYN-ACK → ACK captured → Established.  Returns (handle, local_isn,
/// remote_isn).  The local ISN is PARSED from the seam's own SYN (never
/// hardcoded).
fn establish_tcp(local_port: u16, remote_port: u16) -> (SocketHandle, i32, i32) {
    const REMOTE_ISN: i32 = 1000;
    let handle = add_tcp_socket();
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<tcp::Socket>(handle);
        s.connect(core.iface.context(), (IpAddress::Ipv4(PEER), remote_port), local_port)
            .expect("pin: connect");
    }
    stack::drive_stack(); // SYN out
    let syn = tx_tcp(tx_count() - 1);
    assert!(syn.syn && syn.ack.is_none(), "pin: first frame is a bare SYN");
    assert_eq!(syn.src, GUEST);
    assert_eq!(syn.dst, PEER);
    assert_eq!(syn.sport, local_port);
    assert_eq!(syn.dport, remote_port);
    let local_isn = syn.seq;

    push_rx(tcp4_frame(
        PEER,
        GUEST,
        remote_port,
        local_port,
        REMOTE_ISN,
        Some(local_isn + 1),
        TcpControl::Syn,
        &[],
    ));
    stack::drive_stack(); // SYN-ACK in → ACK out
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin: stack installed");
        let s = core.sockets.get::<tcp::Socket>(handle);
        assert_eq!(s.state(), tcp::State::Established, "pin: established after handshake");
    }
    (handle, local_isn, REMOTE_ISN)
}

// ---------------------------------------------------------------------------
// Stack installation and drive.
// ---------------------------------------------------------------------------

#[test]
fn seam_installs_and_drives_clean() {
    let _serial = fresh_scripted_stack();

    // An idle stack drives to quiescence: no ingress, no egress, no pending
    // timers → the deadline disarms and nothing wakes.
    stack::drive_stack();
    assert_eq!(stack::net_deadline(), None);
    assert_eq!(take_wake_log(), Vec::<u64>::new());

    // No debt, and a drain on a clear flag is a no-op.
    assert!(!stack::drain_debt_if_set());

    // A deadline that has not passed wakes nobody and sets no debt; one that
    // HAS passed with zero registered waiters sets the debt, and the drain
    // clears it and drives (idles) the stack.
    stack::NET_DEADLINE.store(1000, Ordering::Release);
    stack::tick_check(999);
    assert_eq!(take_wake_log(), Vec::<u64>::new());
    stack::tick_check(1000);
    assert!(stack::STACK_DEBT.load(Ordering::Acquire));
    assert!(stack::drain_debt_if_set());
    assert_eq!(stack::net_deadline(), None);
}

// ---------------------------------------------------------------------------
// DHCP exchange with no configured interface address (contract §12.6).
// ---------------------------------------------------------------------------

/// ipconfig's DHCP exchange shape (main.c:923-963): announce udp!*!68 →
/// headers mode → full-size Bootp datagrams, broadcast dst
/// 255.255.255.255:67 for Discover/Request.  The pin's payload stands in
/// for Bootp: the 236-byte fixed part is zeros here, the magic cookie is
/// real (99 130 83 99), and a marker tail proves payload integrity.
const DHCP_MARKER: &[u8] = b"DEVIP-OQ1-DISCOVER";
const OFFER_MARKER: &[u8] = b"DEVIP-OQ1-OFFER";

fn bootp_shaped_payload(marker: &[u8]) -> Vec<u8> {
    let mut p = alloc_vec(240); // the Bootp fixed part + magic cookie
    p[236..240].copy_from_slice(&[99, 130, 83, 99]);
    p.extend_from_slice(marker);
    p
}

#[test]
fn dhcp_shaped_exchange_sources_0_0_0_0_on_the_wire() {
    let _serial = fresh_scripted_stack();

    // NO configured interface address — the DHCP preconfig state.  (The
    // `add 0.0.0.0 0.0.0.0` write is absorbed devip-side per contract
    // §12.6 — smoltcp's update_ip_addrs would PANIC on it.)
    let handle = {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let mut s = udp::Socket::new(
            PacketBuffer::new(std::vec![PacketMetadata::EMPTY; 4], alloc_vec(4096)),
            PacketBuffer::new(std::vec![PacketMetadata::EMPTY; 4], alloc_vec(4096)),
        );
        // ipconfig: announce("udp!*!68") — port 68, no address.
        s.bind(IpListenEndpoint { addr: None, port: 68 }).expect("pin: bind 68");
        s.set_hop_limit(Some(255)); // the bridge's discipline (contract §12.8)
        core.sockets.add(s)
    };

    // LEG 1 — the NAIVE shape (no explicit local_address): the datagram
    // must NOT leave.  smoltcp's udp dispatch drops it SILENTLY
    // (get_source_address returns None on an address-less interface;
    // net_trace only, no error) — this leg pins WHY the bridge must set
    // UdpMetadata.local_address explicitly from the conv's recorded laddr.
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<udp::Socket>(handle);
        s.send_slice(
            &bootp_shaped_payload(DHCP_MARKER),
            IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::BROADCAST), 67),
        )
        .expect("pin: naive send enqueues (the drop is at dispatch)");
    }
    stack::drive_stack();
    assert_eq!(tx_count(), 0, "pin: the naive shape is silently dropped (no src address)");

    // LEG 2 — the BRIDGE shape: local_address = Some(0.0.0.0) (the conv's
    // absorbed-DHCP laddr).  The Discover MUST leave with src 0.0.0.0,
    // dst 255.255.255.255, udp 68 → 67, payload intact.
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<udp::Socket>(handle);
        let mut meta = UdpMetadata::from(IpEndpoint::new(IpAddress::Ipv4(Ipv4Address::BROADCAST), 67));
        meta.local_address = Some(IpAddress::Ipv4(Ipv4Address::UNSPECIFIED));
        s.send_slice(&bootp_shaped_payload(DHCP_MARKER), meta).expect("pin: bridge send");
    }
    stack::drive_stack();
    assert_eq!(tx_count(), 1, "pin: the bridge shape emits exactly one frame");
    let (src, dst, sport, dport, payload) = {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin: stack installed");
        parse_udp4(&core.dev_scripted().tx_log[0])
    };
    assert_eq!(src, Ipv4Address::UNSPECIFIED, "OQ-1 verdict: src 0.0.0.0 ON THE WIRE");
    assert_eq!(dst, Ipv4Address::BROADCAST);
    assert_eq!((sport, dport), (68, 67));
    assert!(payload.ends_with(DHCP_MARKER), "pin: payload integrity");

    // LEG 3 — the OFFER comes back: broadcast dst to our port 68 with STILL
    // no configured address (the slirp DHCP server's shape).  The socket
    // must accept it (udp accepts(): port match; broadcast dst).
    push_rx(udp4_frame(DHCP_SERVER, Ipv4Address::BROADCAST, 67, 68, &bootp_shaped_payload(OFFER_MARKER)));
    stack::drive_stack();
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<udp::Socket>(handle);
        assert!(s.can_recv(), "pin: the broadcast Offer is accepted with no iface address");
        let mut buf = alloc_vec(4096);
        let (n, meta) = s.recv_slice(&mut buf).expect("pin: recv the Offer");
        assert_eq!(meta.endpoint.addr, IpAddress::Ipv4(DHCP_SERVER));
        assert_eq!(meta.endpoint.port, 67);
        assert!(buf[..n].ends_with(OFFER_MARKER), "pin: Offer payload integrity");
    }
}

// ---------------------------------------------------------------------------
// Pin (a) — the waker bridge fires on socket RX data, on peer close, and on
// send-buffer space; the recorded wakee pid is woken exactly once per
// registration.
// ---------------------------------------------------------------------------

#[test]
fn waker_bridge_fires_on_rx_close_and_buffer_space() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    let (handle, local_isn, remote_isn) = establish_tcp(49152, 1234);

    // The handshake's state transitions fire registered wakers; we register
    // AFTER establish, so the log starts empty here.
    assert_eq!(take_wake_log(), Vec::<u64>::new());

    // EVENT 1 — RX data: register the recv waker, inject a data segment.
    register_rx_tcp(handle);
    push_rx(tcp4_frame(
        PEER,
        GUEST,
        1234,
        49152,
        remote_isn + 1,
        Some(local_isn + 1),
        TcpControl::Psh,
        b"hello",
    ));
    stack::drive_stack();
    assert_eq!(take_wake_log(), std::vec![STUB_PID], "pin (a): RX data woke the wakee once");
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<tcp::Socket>(handle);
        assert!(s.can_recv());
        let mut buf = alloc_vec(64);
        let n = s.recv_slice(&mut buf).expect("pin: recv");
        assert_eq!(&buf[..n], b"hello");
    }

    // EVENT 2 — send-buffer space: fill a TX slice, drive it out, then the
    // peer's ACK frees the buffer → the SEND waker fires.
    register_tx_tcp(handle);
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<tcp::Socket>(handle);
        s.send_slice(b"xyz").expect("pin: send");
    }
    stack::drive_stack(); // data out
    assert_eq!(take_wake_log(), Vec::<u64>::new(), "pin (a): no wake before the ACK");
    push_rx(tcp4_frame(
        PEER,
        GUEST,
        1234,
        49152,
        remote_isn + 6,
        Some(local_isn + 4), // acking "xyz"
        TcpControl::None,
        &[],
    ));
    stack::drive_stack();
    assert_eq!(take_wake_log(), std::vec![STUB_PID_TX], "pin (a): freed buffer woke the TX wakee once");

    // EVENT 3 — peer close: FIN → CloseWait → the recv waker fires (a
    // pending read must observe the close).
    register_rx_tcp(handle);
    push_rx(tcp4_frame(
        PEER,
        GUEST,
        1234,
        49152,
        remote_isn + 6,
        Some(local_isn + 4),
        TcpControl::Fin,
        &[],
    ));
    stack::drive_stack();
    assert_eq!(take_wake_log(), std::vec![STUB_PID], "pin (a): peer close woke the wakee once");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin: stack installed");
        let s = core.sockets.get::<tcp::Socket>(handle);
        assert_eq!(s.state(), tcp::State::CloseWait);
    }
}

// ---------------------------------------------------------------------------
// Wake every waiter on the conversation, including readers displaced
// from the socket's single waker slot by a later registration.
// ---------------------------------------------------------------------------

#[test]
fn a_socket_wake_reaches_every_waiter_of_the_conv() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    let (handle, local_isn, remote_isn) = establish_tcp(49152, 1234);
    assert_eq!(take_wake_log(), Vec::<u64>::new());

    // Two waiters on one tcp conv: a second reader on the same data file.
    // The conv's own slot is armed by the LAST to block.
    let (id, _guard) = alloc_tcp_conv();
    {
        let node = crate::mcslock::LockNode::new();
        let mut t = crate::devip::conv::TABLES.lock(&node);
        let c = &mut t.table_mut(Proto::Tcp)[id];
        c.waiters.register(11);
        c.waiters.register(12);
    }
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        crate::devip::TCP_RX_SLOTS[id].arm(12, stack::conv_key(Proto::Tcp, id));
        core.sockets
            .get_mut::<tcp::Socket>(handle)
            .register_recv_waker(&crate::devip_waker::waker_for(&crate::devip::TCP_RX_SLOTS[id]));
    }
    push_rx(tcp4_frame(
        PEER,
        GUEST,
        1234,
        49152,
        remote_isn + 1,
        Some(local_isn + 1),
        TcpControl::Psh,
        b"hello",
    ));
    stack::drive_stack();
    let mut woken = take_wake_log();
    woken.sort_unstable();
    assert_eq!(woken, std::vec![11, 12], "pin (a2): the wake reached both waiters of the conv");
}

// ---------------------------------------------------------------------------
// Pin (b) — the lost-wakeup shape: register → scripted wake → re-register
// cycles never lose a wake; a quiet drive never consumes the waker.
// ---------------------------------------------------------------------------

#[test]
fn register_wake_reregister_never_loses_a_wake() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    let handle = {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let mut s = udp::Socket::new(
            PacketBuffer::new(std::vec![PacketMetadata::EMPTY; 4], alloc_vec(4096)),
            PacketBuffer::new(std::vec![PacketMetadata::EMPTY; 4], alloc_vec(4096)),
        );
        s.bind(68).expect("pin: bind");
        core.sockets.add(s)
    };

    for cycle in 0..3 {
        // The conv's discipline: arm the slot BEFORE registering; every wake
        // is followed by a re-registration and a can_recv re-check
        // (spurious-wake discipline — a wake guarantees nothing).
        register_rx_udp(handle);
        push_rx(udp4_frame(PEER, GUEST, 1000 + cycle, 68, &[cycle as u8]));
        stack::drive_stack();
        assert_eq!(
            take_wake_log(),
            std::vec![STUB_PID],
            "pin (b): cycle {cycle} — the wake fired exactly once"
        );

        // The waker is ONE-SHOT: it was consumed by the wake.  A QUIET drive
        // must not fabricate a wake, and the re-registered waker must survive
        // it (a wake with no progress still leaves a registered waker).
        register_rx_udp(handle);
        stack::drive_stack();
        assert_eq!(
            take_wake_log(),
            Vec::<u64>::new(),
            "pin (b): cycle {cycle} — a quiet drive wakes nobody and keeps the waker"
        );

        // Drain the datagram (the conv's re-check observes can_recv and
        // consumes; then the loop would re-register + re-block).
        {
            let mut g = stack::enter_stack();
            let core = g.core.as_mut().expect("pin: stack installed");
            let s = core.sockets.get_mut::<udp::Socket>(handle);
            assert!(s.can_recv(), "pin (b): cycle {cycle} — re-check observes the datagram");
            let mut buf = alloc_vec(64);
            let (n, meta) = s.recv_slice(&mut buf).expect("pin: recv");
            assert_eq!(n, 1);
            assert_eq!(buf[0], cycle as u8);
            assert_eq!(meta.endpoint.addr, IpAddress::Ipv4(PEER));
            assert!(!s.can_recv());
        }
    }
}

// ---------------------------------------------------------------------------
// NET_WAITERS membership ends on loop exit. Otherwise RX and tick wakes
// can reach processes that have exited or blocked elsewhere. Exercise
// both IRQ entry points (`note_rx_pending` and `tick_check`) directly
// through the stub-wake-log harness: no socket is needed — the waiter
// set is the unit under pin.
// ---------------------------------------------------------------------------

#[test]
fn multi_waiter_drain_wakes_every_registered_waiter_once() {
    let _serial = fresh_scripted_stack();
    let a = STUB_PID;
    let b = STUB_PID_TX;
    stack::register_net_waiter(a);
    stack::register_net_waiter(b);
    // The RX-IRQ entry's drain-all contract: EVERY registered waiter is
    // woken in ONE shot (the herd the wake hook takes — the contract the
    // fix preserves; presence-based, never order-asserted).
    stack::note_rx_pending();
    let mut log = take_wake_log();
    log.sort_unstable();
    assert_eq!(
        log,
        {
            let mut want = std::vec![a, b];
            want.sort_unstable();
            want
        },
        "pin (17-07): the drain-all wakes every registered waiter in one shot"
    );
    // The drain is total: a quiet second RX finds NO waiters (the set
    // emptied by the first drain) and sets the stack-debt flag instead.
    stack::note_rx_pending();
    assert_eq!(take_wake_log(), Vec::<u64>::new());
    assert!(
        stack::STACK_DEBT.load(core::sync::atomic::Ordering::Acquire),
        "pin (17-07): the drain is total — the second RX sets the debt flag, wakes nobody"
    );
}

#[test]
fn deregistered_waiter_is_absent_from_the_next_rx_wake() {
    let _serial = fresh_scripted_stack();
    stack::register_net_waiter(STUB_PID);
    // The block-loop EXIT contract (the fix): a waiter that left the
    // blocking path deregisters — a stale registration must never ride
    // the next wake (no spurious kick of a context blocked elsewhere,
    // no wake of an exited pid).
    stack::deregister_net_waiter(STUB_PID);
    stack::register_net_waiter(STUB_PID_TX);
    stack::note_rx_pending();
    assert_eq!(
        take_wake_log(),
        std::vec![STUB_PID_TX],
        "pin (17-07): the deregistered pid is absent from the next RX wake — the set holds exactly the live waiters"
    );
    // Dereg of a pid not present is a no-op (a wake already drained it
    // and the loop never re-blocked) — the exit path never faults.
    stack::deregister_net_waiter(STUB_PID_TX);
    stack::deregister_net_waiter(STUB_PID_TX);
    stack::register_net_waiter(STUB_PID);
    stack::note_rx_pending();
    assert_eq!(
        take_wake_log(),
        std::vec![STUB_PID],
        "pin (17-07): double dereg then re-register behaves exactly"
    );
}

#[test]
fn reregistered_waiter_is_woken_by_the_next_drain() {
    let _serial = fresh_scripted_stack();
    // The re-block discipline PRESERVED by the fix: a wake drains the
    // set, the loop iterates, re-registers before every re-block — the
    // next drain reaches the waiter again (wakeup-loss-free; pin (b)'s
    // socket-level twin, at the waiter-set level).
    stack::register_net_waiter(STUB_PID);
    stack::note_rx_pending();
    assert_eq!(take_wake_log(), std::vec![STUB_PID]);
    stack::register_net_waiter(STUB_PID);
    stack::note_rx_pending();
    assert_eq!(
        take_wake_log(),
        std::vec![STUB_PID],
        "pin (17-07): the re-registered waiter is found by the next drain"
    );
}

#[test]
fn tick_wake_twin_respects_the_deregister_contract() {
    let _serial = fresh_scripted_stack();
    // The timer twin (tick_check — the other IRQ-context drain entry,
    // deadline-gated): same contracts, both waiters woken when the
    // deadline passes, the deregistered one absent.
    stack::register_net_waiter(STUB_PID);
    stack::register_net_waiter(STUB_PID_TX);
    stack::NET_DEADLINE.store(10, core::sync::atomic::Ordering::Release);
    stack::tick_check(20);
    let mut log = take_wake_log();
    log.sort_unstable();
    let mut want = std::vec![STUB_PID, STUB_PID_TX];
    want.sort_unstable();
    assert_eq!(
        log, want,
        "pin (17-07): an expired deadline wakes every registered waiter (the tick twin)"
    );
    stack::register_net_waiter(STUB_PID);
    stack::deregister_net_waiter(STUB_PID);
    stack::NET_DEADLINE.store(10, core::sync::atomic::Ordering::Release);
    stack::tick_check(30);
    assert_eq!(
        take_wake_log(),
        Vec::<u64>::new(),
        "pin (17-07): a deadline past with every waiter deregistered wakes nobody (debt instead)"
    );
}

// ---------------------------------------------------------------------------
// Pin (c) — deadline arming from poll_at across a retransmit schedule.
// ---------------------------------------------------------------------------

#[test]
fn deadline_arms_from_poll_at_across_retransmit() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    // The unanswered SYN arms the initial retransmit deadline (1000 ms).
    let handle = add_tcp_socket();
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<tcp::Socket>(handle);
        s.connect(core.iface.context(), (IpAddress::Ipv4(PEER), 1234), 49152).expect("pin: connect");
    }

    stack::drive_stack(); // SYN out, retransmit timer armed
    assert_eq!(tx_count(), 1, "pin (c): the SYN left");
    assert_eq!(
        stack::net_deadline(),
        Some(1000),
        "pin (c): NET_DEADLINE armed from poll_at in tick units (1 tick = 1 ms; RTO initial 1000 ms)"
    );

    // The deadline fires: the tick sweep's check wakes nobody (no waiters
    // registered — pin (g) covers the debt path), so DRIVE directly at the
    // deadline; the retransmit fires and the deadline RE-ARMS strictly
    // later (RFC 6298 backoff — the pin records the shape, not the factor).
    set_ticks(1000);
    stack::drive_stack();
    assert_eq!(tx_count(), 2, "pin (c): the retransmit fired at the deadline");
    let retransmits = tx_tcp(1);
    assert!(retransmits.syn, "pin (c): the retransmit is the SYN again");
    let next = stack::net_deadline().expect("pin (c): re-armed after the retransmit");
    assert!(next > 1000, "pin (c): the re-armed deadline ({next}) is strictly later");
}

// ---------------------------------------------------------------------------
// Pin (d) — the accept-pool demux: two listening pool members on the same
// port; two scripted inbound SYNs land on TWO DISTINCT members (smoltcp's
// accepts() tuple-unset behavior), leaving zero still-Listen members.
// ---------------------------------------------------------------------------

#[test]
fn accept_pool_demuxes_two_syns_to_two_members() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    // announce(7) with a test-scaled depth of 2 (the production depth is
    // devip-exact Maxincall = 128 — contract §12.3; the demux SHAPE is
    // depth-independent).
    let mut pool = stack::AcceptPool::announce(2, 7, stack::CoreSel::Loopback).expect("pin: announce");
    assert_eq!(pool.members().len(), 2);
    assert!(pool.all_listening(), "pin (d): the pool starts all-Listen");

    // SYN #1 → absorbed by the first still-Listen member.
    push_rx(tcp4_frame(PEER, GUEST, 1111, 7, 500, None, TcpControl::Syn, &[]));
    stack::drive_stack();
    assert_eq!(pool.listening_count(), 1, "pin (d): one member absorbed the first SYN");

    // SYN #2 (a DIFFERENT remote quad) → absorbed by the OTHER member (the
    // first member's tuple is bound, so its accepts() rejects the new SYN).
    push_rx(tcp4_frame(PEER2, GUEST, 2222, 7, 600, None, TcpControl::Syn, &[]));
    stack::drive_stack();
    assert_eq!(
        pool.listening_count(),
        0,
        "pin (d): two SYNs landed on TWO DISTINCT members — zero still-Listen"
    );

    // The listen-file open's shape: pop the connected members (oldest
    // first), then refill tops the pool back to depth with fresh Listeners.
    let first = pool.take_connected().expect("pin (d): a connected member");
    let second = pool.take_connected().expect("pin (d): a second connected member");
    assert_ne!(first, second, "pin (d): distinct members");
    pool.refill().expect("pin (d): refill");
    assert_eq!(pool.members().len(), 2);
    assert!(pool.all_listening(), "pin (d): refill restores all-Listen");
}

// ---------------------------------------------------------------------------
// Pin (g) — the stack-debt drain: a deadline firing with zero registered
// waiters sets STACK_DEBT; the next drain_debt_if_set() drives the stack
// and clears it.
// ---------------------------------------------------------------------------

#[test]
fn stack_debt_drains_on_next_op() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    // The unanswered connect arms the 1000-tick retransmit deadline.
    let handle = add_tcp_socket();
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin: stack installed");
        let s = core.sockets.get_mut::<tcp::Socket>(handle);
        s.connect(core.iface.context(), (IpAddress::Ipv4(PEER), 1234), 49152).expect("pin: connect");
    }
    stack::drive_stack();
    assert_eq!(stack::net_deadline(), Some(1000));
    assert_eq!(tx_count(), 1);

    // The deadline fires with ZERO registered waiters (nobody blocked in a
    // devip op): the tick sweep sets the debt instead of waking anyone.
    // (tick_check takes the observed tick count as a parameter — the clock
    // only matters when a DRIVE runs: poll_maintenance compares the
    // retransmit timer against instant_now().)
    stack::tick_check(999);
    assert!(!stack::STACK_DEBT.load(Ordering::Acquire), "pin (g): no debt before the deadline");
    set_ticks(1000); // time reaches the deadline — the drain's drive runs at t=1000
    stack::tick_check(1000);
    assert!(stack::STACK_DEBT.load(Ordering::Acquire), "pin (g): the fired deadline set the debt");
    assert_eq!(take_wake_log(), Vec::<u64>::new(), "pin (g): no waiters to wake");

    // The next devip-dispatched op drains the debt FIRST: the stack drives
    // (the retransmit fires — the TX count bumps) and the flag clears.
    assert!(stack::drain_debt_if_set());
    assert!(!stack::STACK_DEBT.load(Ordering::Acquire), "pin (g): the drain cleared the flag");
    assert_eq!(tx_count(), 2, "pin (g): the draining drive fired the retransmit");
    assert!(stack::net_deadline().expect("pin (g): re-armed") > 1000);

    // A second drain on a clear flag is a no-op.
    assert!(!stack::drain_debt_if_set());
}

// ---------------------------------------------------------------------------
// UDP and conversation isolation on the scripted stack.
// ---------------------------------------------------------------------------

/// Drop-guard: every pin conv-closes what it allocated (a stale conv's
/// SocketHandle names a prior pin's SocketSet — close drops it).
struct ConvGuard(crate::devip::conv::Proto, usize);

impl Drop for ConvGuard {
    fn drop(&mut self) {
        crate::devip::conv::conv_close(self.0, self.1);
    }
}

/// A conv allocation tracked to close at scope end.
fn alloc_udp_conv() -> (usize, ConvGuard) {
    let id = crate::devip::conv::conv_alloc(crate::devip::conv::Proto::Udp)
        .expect("pin: udp clone allocates");
    (id, ConvGuard(crate::devip::conv::Proto::Udp, id))
}

/// The wedged reader's pid (never armed on a waker, never woken — the
/// wedge simulation).
const WEDGED_PID: u64 = 77;

/// The v4-mapped 16-byte form (the devip address model).
fn mapped(a: Ipv4Address) -> [u8; 16] {
    crate::devip::v4prefix_of(&a.octets())
}

/// Read one udp conv's (state, headers, laddr, lport, raddr, rport,
/// announcer, incall len, dataq len) — the pin inspection surface.
fn udp_conv_snapshot(
    id: usize,
) -> (
    crate::devip::conv::ConvState,
    u8,
    [u8; 16],
    u16,
    [u8; 16],
    u16,
    Option<usize>,
    usize,
    usize,
) {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let c = &t.table(crate::devip::conv::Proto::Udp)[id];
    (
        c.state,
        c.headers,
        c.laddr,
        c.lport,
        c.raddr,
        c.rport,
        c.announcer,
        c.incall.len(),
        c.dataq.len(),
    )
}

/// Pop a spawned conv's data queue head (the pin's delivered-datagram
/// readback).
fn udp_dataq_front(id: usize) -> Option<Vec<u8>> {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    t.table(crate::devip::conv::Proto::Udp)[id].dataq.front().cloned()
}

/// The conv's recorded ttl/tos (the ctl-isolation pin's readback).
fn udp_conv_ttl_tos(id: usize) -> (u32, u32) {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let c = &t.table(crate::devip::conv::Proto::Udp)[id];
    (c.ttl, c.tos)
}

/// The conv's hangup + errq head (the advise pin's readback).
fn udp_conv_hangup_err(id: usize) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let c = &t.table(crate::devip::conv::Proto::Udp)[id];
    (c.hangup.clone(), c.errq.front().cloned())
}

/// (e) The headers-mode pin (contract §6.2): a scripted inbound datagram
/// to an announced, headers-mode conv reads back as the EXACT 52-byte
/// Udphdr prefix (raddr[16] laddr[16] ifcaddr[16] rport[2] lport[2] —
/// v4 mapped into v6 form, big-endian ports) + the payload, in one
/// datagram-at-once read.
#[test]
fn udp_headers_mode_synthesizes_the_52_byte_prefix() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"announce 7")
        .expect("pin (e): announce");
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"headers")
        .expect("pin (e): headers");
    let lport = udp_conv_snapshot(id).3;
    assert_eq!(lport, 7, "pin (e): announce bound port 7");
    assert_eq!(udp_conv_snapshot(id).1, 7, "pin (e): headers=7 recorded");

    push_rx(udp4_frame(PEER, GUEST, 4321, 7, b"pin payload"));
    stack::drive_stack();

    let mut buf = [0u8; 128];
    let n = crate::devip::proto::udp_read_data(id, &mut buf).expect("pin (e): read delivers") as usize;
    assert_eq!(n, 52 + 11, "pin (e): one datagram, prefix + payload");
    assert_eq!(&buf[0..16], &mapped(PEER), "pin (e): raddr");
    assert_eq!(&buf[16..32], &mapped(GUEST), "pin (e): laddr (the receiving address)");
    assert_eq!(&buf[32..48], &mapped(GUEST), "pin (e): ifcaddr (the receiving interface's local)");
    assert_eq!(&buf[48..50], &4321u16.to_be_bytes(), "pin (e): rport big-endian");
    assert_eq!(&buf[50..52], &7u16.to_be_bytes(), "pin (e): lport big-endian");
    assert_eq!(&buf[52..n], b"pin payload", "pin (e): the payload verbatim");
}

/// The Fsnewcall pin (contract §6.2): a datagram from a NEW remote quad
/// to an announced (non-headers) conv spawns a new Connected conv
/// carrying the quad + the datagram; the announcer's incall queue holds
/// it until the listen open pops it (the returned chan names the NEW
/// conv's ctl).  A repeat datagram from the same quad lands on the SAME
/// spawned conv; a new quad spawns another.
#[test]
fn udp_fsnewcall_spawns_on_new_remote_quad() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"announce 7")
        .expect("pin (spawn): announce");

    // New quad → spawn.
    push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"one"));
    stack::drive_stack(); // the scripted frame reaches the socket at poll
    crate::devip::proto::udp_rx_drain();
    let snap = udp_conv_snapshot(id);
    assert_eq!(snap.7, 1, "pin (spawn): one incall after the first datagram");
    let nid = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        t.table(crate::devip::conv::Proto::Udp)[id].incall[0]
    };
    let spawned = udp_conv_snapshot(nid);
    assert_eq!(spawned.0, crate::devip::conv::ConvState::Connected, "pin (spawn): Connected");
    assert_eq!(spawned.4, mapped(PEER), "pin (spawn): raddr is the sender");
    assert_eq!(spawned.5, 5000, "pin (spawn): rport is the sender's");
    assert_eq!(spawned.3, 7, "pin (spawn): lport is the announced port");
    assert_eq!(spawned.6, Some(id), "pin (spawn): the announcer back-link");
    assert_eq!(udp_dataq_front(nid).as_deref(), Some(&b"one"[..]), "pin (spawn): the first datagram delivered");

    // Same quad → the SAME conv (no second spawn).
    push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"two"));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    assert_eq!(udp_conv_snapshot(id).7, 1, "pin (spawn): no second spawn for a known quad");
    assert_eq!(udp_conv_snapshot(nid).8, 2, "pin (spawn): the repeat datagram queued on the same conv");

    // New quad → another spawn.
    push_rx(udp4_frame(PEER2, GUEST, 5001, 7, b"three"));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    assert_eq!(udp_conv_snapshot(id).7, 2, "pin (spawn): a second incall for the new quad");

    // The listen open pops the FIRST spawned conv — the returned chan
    // names the NEW conv's ctl (the file-level listen/accept path).
    let lqid = crate::dat::Qid {
        path: crate::devip::qid(crate::devip::conv::Proto::Udp.index(), id as u64, crate::devip::QLISTEN),
        vers: 0,
        typ: crate::dat::QTFILE,
    };
    let lc = crate::dat::Chan::new(crate::dat::DEV_IP, lqid, crate::dat::OREAD);
    let nc = crate::devip::open(&lc, crate::dat::OREAD).expect("pin (spawn): listen open");
    let popped = ((nc.qid.path >> 5) & 0xfff) as usize; // QID(p,c,y): c at bits 5..17
    assert_eq!(popped, nid, "pin (spawn): listen pops the first incoming call");
    assert_eq!(udp_conv_snapshot(id).7, 1, "pin (spawn): the incall queue popped");

    // The spawned conv's own data read delivers the queued datagrams in
    // order (Qmsg datagram-at-once).
    let mut buf = [0u8; 64];
    let n = crate::devip::proto::udp_read_data(nid, &mut buf).expect("pin (spawn): spawned read") as usize;
    assert_eq!(&buf[..n], b"one", "pin (spawn): first datagram first");
    let n = crate::devip::proto::udp_read_data(nid, &mut buf).expect("pin (spawn): spawned read") as usize;
    assert_eq!(&buf[..n], b"two", "pin (spawn): second datagram next");

    // Close out the spawned convs (the announcer's guard covers its own
    // close; incall convs are closed by the announcer's last close).
    // (An earlier `let _ = nc;` dropped the Chan value WITHOUT closing
    // the conv — the popped spawned conv leaked across pins, and a later
    // pin announcing the same port+quad found the stale conv in the
    // drain's per-quad demux instead of spawning fresh.)
    crate::devip::close(&nc);
}

/// A UDP reply on an accepted conversation uses the announcer's socket
/// with the accepted quad as metadata. A closed or recycled announcer
/// must return an error rather than sending from an unrelated port.
#[test]
fn udp_spawned_conv_writes_ride_the_announcers_socket() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"announce 7")
        .expect("pin (spawnwr): announce");

    // A datagram from a new quad spawns the conv (the Fsnewcall pin's
    // shape).
    push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"ping"));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    let nid = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        t.table(crate::devip::conv::Proto::Udp)[id].incall[0]
    };

    // The reply on the spawned conv's data file goes ON THE WIRE with
    // the conv's quad: src GUEST:7 (the announced port wins), dst
    // PEER:5000 (the sender's).
    let base = tx_count();
    let n = crate::devip::proto::udp_write_data(nid, b"pong").expect("pin (spawnwr): the spawned write sends");
    assert_eq!(n, 4, "pin (spawnwr): the full count");
    let (src, dst, sport, dport, payload) = {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (spawnwr): stack installed");
        parse_udp4(core.dev_scripted().tx_log.get(base).expect("pin (spawnwr): a TX frame"))
    };
    assert_eq!((src, dst), (GUEST, PEER), "pin (spawnwr): the reply's addresses");
    assert_eq!((sport, dport), (7, 5000), "pin (spawnwr): the reply's ports — the announced lport wins");
    assert_eq!(payload, b"pong", "pin (spawnwr): the payload verbatim");

    // The dead-announcer arm: pop the spawned conv (the listen open), then
    // close the announcer — the spawned conv's write errors loudly.
    let lqid = crate::dat::Qid {
        path: crate::devip::qid(crate::devip::conv::Proto::Udp.index(), id as u64, crate::devip::QLISTEN),
        vers: 0,
        typ: crate::dat::QTFILE,
    };
    let lc = crate::dat::Chan::new(crate::dat::DEV_IP, lqid, crate::dat::OREAD);
    let nc = crate::devip::open(&lc, crate::dat::OREAD).expect("pin (spawnwr): listen open");
    crate::devip::conv::conv_close(crate::devip::conv::Proto::Udp, id);
    let e = crate::devip::proto::udp_write_data(nid, b"pong")
        .expect_err("pin (spawnwr): a dead announcer errors loudly");
    assert_eq!(e, "udp: no socket on spawned conv", "pin (spawnwr): the loud-error string");
    crate::devip::close(&nc);
}

/// Bound each spawned queue by both `UDP_RX_META` datagrams and `UDP_BUF`
/// bytes. Count excess datagrams as drops even if the reader never runs.
#[test]
fn udp_spawned_conv_dataq_is_capped() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"announce 7")
        .expect("pin (cap): announce");
    // Parse the stats file's InErrors line (the drop counter).
    fn in_errors() -> u64 {
        let content = crate::devip::proto::udp_stats();
        let text = std::string::String::from_utf8_lossy(&content);
        text.lines()
            .find_map(|l| l.strip_prefix("InErrors: "))
            .expect("pin (cap): the InErrors line")
            .trim()
            .parse()
            .expect("pin (cap): a number")
    }

    // The count cap: flood one quad well past UDP_RX_META (8) datagrams —
    // the queue holds exactly 8 (the first + 7 more), the rest drop.
    push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"first"));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    let nid = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        t.table(crate::devip::conv::Proto::Udp)[id].incall[0]
    };
    let before = in_errors();
    for _ in 0..12 {
        push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"flood"));
        stack::drive_stack();
        crate::devip::proto::udp_rx_drain();
    }
    assert_eq!(udp_conv_snapshot(nid).8, 8, "pin (cap): the datagram-count cap (UDP_RX_META parity)");
    assert!(in_errors() > before, "pin (cap): the drops counted");

    // The byte cap: a new quad's conv takes one 48 KiB datagram; the
    // second 48 KiB exceeds the 64 KiB byte budget (UDP_BUF parity) and
    // drops.
    push_rx(udp4_frame(PEER, GUEST, 5001, 7, &alloc_vec(48 * 1024)));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    let nid2 = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        t.table(crate::devip::conv::Proto::Udp)[id].incall[1]
    };
    push_rx(udp4_frame(PEER, GUEST, 5001, 7, &alloc_vec(48 * 1024)));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    assert_eq!(udp_conv_snapshot(nid2).8, 1, "pin (cap): the byte cap dropped the second 48 KiB datagram");
}

/// Concurrent clone opens allocate
/// INDEPENDENT conversations (distinct conv ids, per-proto tables), and
/// a ctl write on one conversation never appears in another's state.
#[test]
fn udp_conv_isolation_distinct_ids_and_ctl_isolation() {
    let _serial = fresh_scripted_stack();
    let (a, _ga) = alloc_udp_conv();
    let (b, _gb) = alloc_udp_conv();
    assert_ne!(a, b, "pin (isolation): concurrent clones allocate distinct conv ids");
    // Cross-proto independence: an icmp clone never collides with udp's table.
    let icmp_id = crate::devip::conv::conv_alloc(crate::devip::conv::Proto::Icmp)
        .expect("pin (isolation): icmp clone");
    let _gi = ConvGuard(crate::devip::conv::Proto::Icmp, icmp_id);
    assert_eq!(
        udp_conv_snapshot(a).0,
        crate::devip::conv::ConvState::Idle,
        "pin (isolation): fresh udp conv is Idle"
    );

    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, a, b"ttl 123")
        .expect("pin (isolation): ttl on A");
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, b, b"tos 5")
        .expect("pin (isolation): tos on B");
    assert_eq!(udp_conv_ttl_tos(a), (123, 0), "pin (isolation): A carries its own ctl");
    assert_eq!(udp_conv_ttl_tos(b), (255, 5), "pin (isolation): B never sees A's write");
}

/// A note interrupts a blocked udp read, as it does icmp and tcp reads.
/// ipconfig's DHCP reader thread blocks on its headers-mode `*!68` conv. If
/// the exit's `kill` note does not end that read, the thread outlives the
/// closes, keeps reading the reset slot, and takes the datagrams meant for
/// the slot's next owner (net-smoke's v6-udp-echo).
#[test]
fn udp_blocked_read_is_interrupted_by_a_note() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"announce *!68")
        .expect("udp note: announce");
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"headers")
        .expect("udp note: headers");
    // The note lands while the reader is parked; stub_block asserts that
    // the reader never parks again with it pending.
    *ON_BLOCK.lock().unwrap() = Some(Box::new(|| NOTE_PENDING.store(true, Ordering::Relaxed)));
    let mut buf = [0u8; 128];
    let r = crate::devip::proto::udp_read_data(id, &mut buf);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    assert_eq!(r, Err("interrupted"), "udp note: the note ends the blocked read");
}

/// The conv's open reference count.
fn udp_inuse(id: usize) -> usize {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    t.table(Proto::Udp)[id].inuse
}

type SharedFds = std::sync::Arc<Mutex<crate::fdgrp::FdGroup>>;

/// ipconfig's DHCP shape in one shared fd table: a clone's ctl fd and the
/// opened data fd of a headers-mode `*!68` conv.  Returns the table, the
/// conv id and the data fd.
fn udp_reader_fds() -> (SharedFds, usize, u64) {
    let id = crate::devip::conv::conv_alloc(Proto::Udp).expect("inflight: clone");
    crate::devip::proto::ctl_write(Proto::Udp, id, b"announce *!68").expect("inflight: announce");
    crate::devip::proto::ctl_write(Proto::Udp, id, b"headers").expect("inflight: headers");
    let file = |q| {
        let path = crate::devip::qid(Proto::Udp.index(), id as u64, q);
        let qid = crate::dat::Qid { path, vers: 0, typ: crate::dat::QTFILE };
        crate::dat::Chan::new(crate::dat::DEV_IP, qid, crate::dat::ORDWR)
    };
    let mut ctl = file(crate::devip::QCTL);
    ctl.mark_open();
    let mut data =
        crate::devip::open(&file(crate::devip::QDATA), crate::dat::ORDWR).expect("inflight: data open");
    data.mark_open();
    let mut g = crate::fdgrp::FdGroup::new();
    g.alloc_lowest(ctl).expect("inflight: ctl fd");
    let data_fd = g.alloc_lowest(data).expect("inflight: data fd");
    assert_eq!(udp_inuse(id), 2, "inflight: the ctl and data opens");
    (std::sync::Arc::new(Mutex::new(g)), id, data_fd)
}

/// The exit's close of every fd (closefgrp), run by a sibling thread.
fn close_all(fds: &SharedFds) {
    let chans = fds.lock().unwrap().drain_all();
    for c in chans {
        crate::namec::close_chan(&c);
    }
}

/// A sibling's close of every fd while a read is blocked on the data fd
/// does not run closeconv: the read's op reference keeps the conv, so a
/// new clone gets another slot.  The reader stays blocked until its note,
/// and its own release is the last close (Harvey: fdtochan's incref,
/// cclose's decref, closeconv only at the last reference).
#[test]
fn udp_close_under_an_inflight_read_keeps_the_slot() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (fds, id, data_fd) = udp_reader_fds();
    let mut op = fds.lock().unwrap().op_ref(data_fd).expect("inflight: op ref");
    let seen = std::sync::Arc::new(Mutex::new(None));
    let (closer, record) = (fds.clone(), seen.clone());
    *ON_BLOCK.lock().unwrap() = Some(Box::new(move || {
        close_all(&closer);
        let inuse = udp_inuse(id);
        let nid = crate::devip::conv::conv_alloc(Proto::Udp).expect("inflight: second clone");
        *record.lock().unwrap() = Some((inuse, nid));
        NOTE_ON_NEXT_BLOCK.store(true, Ordering::Relaxed);
    }));
    let mut buf = [0u8; 128];
    let r = crate::devip::read(&mut op, &mut buf, 0);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    let (inuse, nid) = seen.lock().unwrap().take().expect("inflight: the closer ran");
    let _second = ConvGuard(Proto::Udp, nid);
    assert_ne!(nid, id, "inflight: a clone never gets a slot an in-flight reader holds");
    assert_eq!(inuse, 1, "inflight: the reader's op holds the last reference");
    assert_eq!(r, Err("interrupted"), "inflight: the reader stays blocked until its note");
    assert_eq!(udp_conv_snapshot(id).3, 68, "inflight: the conv is intact while the reader holds it");
    fds.lock().unwrap().op_done(data_fd, op);
    assert_eq!(udp_inuse(id), 0, "inflight: the reader's release is the last close");
    assert_eq!(udp_conv_snapshot(id).0, ConvState::Idle, "inflight: closeconv ran at the last close");
    assert_eq!(udp_conv_snapshot(id).3, 0, "inflight: the slot is reset");
}

/// The reader of a conv whose fds a sibling closed still receives that
/// conv's datagrams (Plan 9: the close is invisible to the in-flight read).
#[test]
fn udp_inflight_reader_still_reads_its_conv_after_a_sibling_close() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (fds, id, data_fd) = udp_reader_fds();
    let mut op = fds.lock().unwrap().op_ref(data_fd).expect("inflight: op ref");
    let closer = fds.clone();
    *ON_BLOCK.lock().unwrap() = Some(Box::new(move || {
        close_all(&closer);
        push_rx(udp4_frame(DHCP_SERVER, GUEST, 67, 68, b"offer"));
        stack::drive_stack();
        NOTE_ON_NEXT_BLOCK.store(true, Ordering::Relaxed);
    }));
    let mut buf = [0u8; 128];
    let r = crate::devip::read(&mut op, &mut buf, 0);
    NOTE_ON_NEXT_BLOCK.store(false, Ordering::Relaxed);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    fds.lock().unwrap().op_done(data_fd, op);
    assert_eq!(r, Ok(52 + 5), "inflight: the datagram reaches the in-flight reader");
    assert_eq!(&buf[52..57], b"offer", "inflight: the payload");
    assert_eq!(udp_inuse(id), 0, "inflight: the reader's release is the last close");
}

/// The listen-file chan for an announced udp conv.
fn udp_listen_chan(id: usize) -> crate::dat::Chan {
    let q = crate::devip::qid(Proto::Udp.index(), id as u64, crate::devip::QLISTEN);
    crate::dat::Chan::new(
        crate::dat::DEV_IP,
        crate::dat::Qid { path: q, vers: 0, typ: crate::dat::QTFILE },
        crate::dat::OREAD,
    )
}

/// A udp listen with no call queued parks until a datagram from a new
/// quad spawns one (Harvey's listen sleep); it never reads the tcp
/// table's slot of the same number.
#[test]
fn udp_listen_parks_until_a_call_arrives() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(Proto::Udp, id, b"announce 7").expect("listen: announce");
    let before = block_count();
    set_on_block(|| {
        push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"call"));
        stack::drive_stack();
        NOTE_ON_NEXT_BLOCK.store(true, Ordering::Relaxed);
    });
    let r = crate::devip::open(&udp_listen_chan(id), crate::dat::OREAD);
    NOTE_ON_NEXT_BLOCK.store(false, Ordering::Relaxed);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    let nc = r.expect("listen: the parked listen takes the call");
    let _call = ConvGuard(Proto::Udp, ((nc.qid.path >> 5) & 0xfff) as usize);
    assert!(block_count() > before, "listen: the listen parked");
}

/// A sibling's close of the announcer's only fd under a blocked listen
/// does not reset the announcer: the listen holds it (Harvey ipopen's
/// inuse++), a new clone gets another slot, the call still arrives, and
/// the listen's release is the last close.
#[test]
fn udp_listen_holds_the_announcer_across_a_sibling_close() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let id = crate::devip::conv::conv_alloc(Proto::Udp).expect("listen: clone");
    crate::devip::proto::ctl_write(Proto::Udp, id, b"announce 7").expect("listen: announce");
    let path = crate::devip::qid(Proto::Udp.index(), id as u64, crate::devip::QCTL);
    let qid = crate::dat::Qid { path, vers: 0, typ: crate::dat::QTFILE };
    let mut ctl = crate::dat::Chan::new(crate::dat::DEV_IP, qid, crate::dat::ORDWR);
    ctl.mark_open();
    let mut g = crate::fdgrp::FdGroup::new();
    g.alloc_lowest(ctl).expect("listen: ctl fd");
    let fds: SharedFds = std::sync::Arc::new(Mutex::new(g));
    let seen = std::sync::Arc::new(Mutex::new(None));
    let (closer, record) = (fds.clone(), seen.clone());
    set_on_block(move || {
        close_all(&closer);
        let inuse = udp_inuse(id);
        let nid = crate::devip::conv::conv_alloc(Proto::Udp).expect("listen: second clone");
        *record.lock().unwrap() = Some((inuse, nid));
        push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"call"));
        stack::drive_stack();
        NOTE_ON_NEXT_BLOCK.store(true, Ordering::Relaxed);
    });
    let r = crate::devip::open(&udp_listen_chan(id), crate::dat::OREAD);
    NOTE_ON_NEXT_BLOCK.store(false, Ordering::Relaxed);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    let (inuse, nid) = seen.lock().unwrap().take().expect("listen: the closer ran");
    let _second = ConvGuard(Proto::Udp, nid);
    assert_ne!(nid, id, "listen: a clone never gets the announcer a listen holds");
    assert_eq!(inuse, 1, "listen: the listen holds the last reference");
    let nc = r.expect("listen: the call arrives at the held announcer");
    let popped = ((nc.qid.path >> 5) & 0xfff) as usize;
    let _call = ConvGuard(Proto::Udp, popped);
    assert_eq!(udp_conv_snapshot(popped).3, 7, "listen: the call is on the announced port");
    assert_eq!(udp_inuse(id), 0, "listen: the listen's release is the last close");
    assert_eq!(udp_conv_snapshot(id).0, ConvState::Idle, "listen: closeconv ran at the last close");
}

/// A wedged reader on conv A
/// (registered, never woken) leaves sibling conv B's data path fully
/// operational — and the wedge's pid is never woken by B's activity.
#[test]
fn udp_wedged_reader_never_blocks_a_sibling_conv() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (a, _ga) = alloc_udp_conv();
    let (b, _gb) = alloc_udp_conv();

    // The wedge: a reader blocked on A forever (registered on the conv +
    // the seam's net-waiter set, never armed on any waker).
    {
        let node = crate::mcslock::LockNode::new();
        let mut t = crate::devip::conv::TABLES.lock(&node);
        t.table_mut(crate::devip::conv::Proto::Udp)[a].waiters.register(WEDGED_PID);
    }
    stack::register_net_waiter(WEDGED_PID);

    // B runs a full round-trip: connect → write (the TX is captured) →
    // scripted reply → read.
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, b, b"connect 10.0.0.2!7000")
        .expect("pin (wedge): B connects");
    let blport = udp_conv_snapshot(b).3;
    assert!(blport != 0, "pin (wedge): connect assigned B a local port");
    crate::devip::proto::udp_write_data(b, b"probe").expect("pin (wedge): B writes");
    assert!(tx_count() >= 1, "pin (wedge): B's datagram left the seam");
    let (src, dst, sport, dport, payload) = {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (wedge): stack installed");
        parse_udp4(core.dev_scripted().tx_log.last().expect("pin (wedge): a TX frame"))
    };
    assert_eq!((src, dst), (GUEST, PEER), "pin (wedge): B's datagram addressed to the peer");
    assert_eq!((sport, dport), (blport, 7000), "pin (wedge): B's quad on the wire");
    assert_eq!(payload, b"probe", "pin (wedge): the payload verbatim");

    push_rx(udp4_frame(PEER, GUEST, 7000, blport, b"reply"));
    stack::drive_stack();
    let mut buf = [0u8; 64];
    let n = crate::devip::proto::udp_read_data(b, &mut buf).expect("pin (wedge): B reads") as usize;
    assert_eq!(&buf[..n], b"reply", "pin (wedge): B's data path fully operational");

    assert!(
        !take_wake_log().contains(&WEDGED_PID),
        "pin (wedge): the wedged reader was never woken by B's activity"
    );
}

/// The advise pin (contract §6.2 + §12.7): an ICMP error associated with
/// the conv qhangups it into the err file unless ignoreadvice — the
/// conv-level wiring pinned host-side (the smoltcp icmp-ingress leg stays
/// unwired per §12.7's listed-but-ungated record).
#[test]
fn udp_advise_hangup_lands_in_errq_unless_ignoreadvice() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (a, _ga) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, a, b"connect 10.0.0.2!7000")
        .expect("pin (advise): A connects");

    crate::devip::proto::udp_advise(a, b"icmp: port unreachable");
    let (hangup, err) = udp_conv_hangup_err(a);
    assert_eq!(hangup.as_deref(), Some(&b"icmp: port unreachable"[..]), "pin (advise): the hangup recorded");
    assert_eq!(err.as_deref(), Some(&b"icmp: port unreachable"[..]), "pin (advise): the err file carries the message");
    // qhangup's semantic: data reads/writes on the conv fail while hung up.
    assert!(crate::devip::proto::udp_read_data(a, &mut [0u8; 16]).is_err(), "pin (advise): read fails");
    assert!(crate::devip::proto::udp_write_data(a, b"x").is_err(), "pin (advise): write fails");

    // ignoreadvice: the advice is dropped entirely.
    let (b, _gb) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, b, b"ignoreadvice")
        .expect("pin (advise): ignoreadvice on B");
    crate::devip::proto::udp_advise(b, b"icmp: whatever");
    let (hangup, err) = udp_conv_hangup_err(b);
    assert!(hangup.is_none() && err.is_none(), "pin (advise): ignoreadvice suppresses the hangup");
}

// ---------------------------------------------------------------------------
// Permanent send failures must return an error rather than wedging the
// writer.  smoltcp 0.14 collapses two PERMANENT failures into the same
// SendError surface as transient TX pressure: an oversized payload
// (PacketBuffer::enqueue's capacity arm returns Full FOREVER) and an
// unaddressable endpoint.  Treated as "buffer full → block", both wedge
// the writer with no wake source (a quiet connection enqueues nothing,
// no send-waker ever fires, poll_at disarms).  The pins assert the
// immediate error (the donor's Etoobig string / the unaddressable
// endpoint error) and that the write never parked.
// ---------------------------------------------------------------------------

#[test]
fn udp_write_oversized_or_unaddressable_errors_instead_of_wedging() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id, b"connect 10.0.0.2!7000")
        .expect("pin (cr02): connect");

    // Oversized: one byte past the socket's 64 KiB TX payload buffer
    // (proto.rs's UDP_BUF) can never enqueue — the donor's Etoobig.
    let before = block_count();
    let e = crate::devip::proto::udp_write_data(id, &alloc_vec(64 * 1024 + 1))
        .expect_err("pin (cr02): the oversized write errors");
    assert_eq!(e, "read or write too large", "pin (cr02): the Etoobig string");
    assert_eq!(block_count(), before, "pin (cr02): the oversized write never parked");

    // Unaddressable: a connected conv whose raddr is the v4-mapped
    // unspecified address reaches send_slice with dst 0.0.0.0 →
    // SendError::Unaddressable — permanent, never a block.
    let (id2, _guard2) = alloc_udp_conv();
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Udp, id2, b"connect 0.0.0.0!7000")
        .expect("pin (cr02): the 0.0.0.0 connect binds");
    let before = block_count();
    let e = crate::devip::proto::udp_write_data(id2, b"probe")
        .expect_err("pin (cr02): the unaddressable write errors");
    assert_eq!(e, "devip: unaddressable endpoint", "pin (cr02): the unaddressable string");
    assert_eq!(block_count(), before, "pin (cr02): the unaddressable write never parked");
}

#[test]
fn icmp_write_oversized_or_unaddressable_errors_instead_of_wedging() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = (crate::devip::conv::conv_alloc(crate::devip::conv::Proto::Icmp)
        .map(|id| (id, ConvGuard(crate::devip::conv::Proto::Icmp, id))))
    .expect("pin (cr02): icmp clone");
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Icmp, id, b"connect 10.0.0.2!7")
        .expect("pin (cr02): connect");

    // Oversized: the write is the 20-byte header area + the ICMP message;
    // one byte of message past the 64 KiB TX buffer (proto.rs's ICMP_BUF)
    // can never enqueue.
    let mut wbuf = alloc_vec(20 + 64 * 1024 + 1);
    wbuf[20] = 8; // EchoRequest (the type byte — cosmetic here)
    let before = block_count();
    let e = crate::devip::proto::icmp_write_data(id, &wbuf)
        .expect_err("pin (cr02): the oversized write errors");
    assert_eq!(e, "read or write too large", "pin (cr02): the Etoobig string");
    assert_eq!(block_count(), before, "pin (cr02): the oversized write never parked");

    // Unaddressable: raddr = the v4-mapped 0.0.0.0.
    let id2 = crate::devip::conv::conv_alloc(crate::devip::conv::Proto::Icmp).expect("pin (cr02): icmp clone 2");
    let _g2 = ConvGuard(crate::devip::conv::Proto::Icmp, id2);
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Icmp, id2, b"connect 0.0.0.0!7")
        .expect("pin (cr02): the 0.0.0.0 connect binds");
    let mut wbuf = alloc_vec(20 + 8);
    wbuf[20] = 8;
    let before = block_count();
    let e = crate::devip::proto::icmp_write_data(id2, &wbuf)
        .expect_err("pin (cr02): the unaddressable write errors");
    assert_eq!(e, "devip: unaddressable endpoint", "pin (cr02): the unaddressable string");
    assert_eq!(block_count(), before, "pin (cr02): the unaddressable write never parked");
}

#[test]
fn icmp6_write_oversized_errors_instead_of_wedging() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let id = crate::devip::conv::conv_alloc(crate::devip::conv::Proto::Icmp6).expect("pin (cr02): icmpv6 clone");
    let _guard = ConvGuard(crate::devip::conv::Proto::Icmp6, id);
    crate::devip::proto::ctl_write(crate::devip::conv::Proto::Icmp6, id, b"connect fec0::2!1")
        .expect("pin (cr02): connect");

    // Oversized: the write is the 40-byte IP6 header area + the message;
    // one byte of message past the 64 KiB TX buffer can never enqueue.
    let mut wbuf = alloc_vec(40 + 64 * 1024 + 1);
    wbuf[40] = 128; // EchoRequest (cosmetic)
    let before = block_count();
    let e = crate::devip::proto::icmp6_write_data(id, &wbuf)
        .expect_err("pin (cr02): the oversized write errors");
    assert_eq!(e, "read or write too large", "pin (cr02): the Etoobig string");
    assert_eq!(block_count(), before, "pin (cr02): the oversized write never parked");
}

// ---------------------------------------------------------------------------
// TCP control and data paths. Inject peer replies from the block hook
// using ON_BLOCK for a single reply or BLOCK_RELAY for a standing relay.
// BLOCK_COUNT records actual parks. Check the 11-state mapping, 128-member
// listen pool, 28-tag stats, timeout and reset handling. Close queues a
// FIN, hangup sends RST, and hangupxmit sequences FIN after queued data.
// ---------------------------------------------------------------------------

use crate::devip::conv::{ConvState, Proto};
use crate::devip::proto;

/// A one-shot action run from inside the block hook (see the section
/// header): the scripted peer's answer lands WHILE the file path is
/// parked — the block hook's invocation IS the park proof.
static ON_BLOCK: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);

/// When set, every block relays newly captured TX frames back as RX (the
/// scripted device CAPTURES, never loops — the guest's LoopbackDev loops
/// internally; this flag makes the scripted device behave like it for the
/// full-exchange pin).
static BLOCK_RELAY: AtomicBool = AtomicBool::new(false);

/// The relay cursor for the scripted-device loopback (the fresh install
/// resets it — the fresh device's tx_log starts empty).
static RELAYED: AtomicU64 = AtomicU64::new(0);

/// Relay newly captured TX frames back as scripted RX (idempotent).
fn relay_new_tx() {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    let dev = core.dev_scripted_mut();
    let from = RELAYED.load(Ordering::Relaxed) as usize;
    if dev.tx_log.len() > from {
        let new: Vec<Vec<u8>> = dev.tx_log[from..].to_vec();
        RELAYED.store(dev.tx_log.len() as u64, Ordering::Relaxed);
        for f in new {
            dev.push_rx(f);
        }
    }
}

/// Install the one-shot on-block action (the scripted answer).
fn set_on_block(act: impl FnOnce() + Send + 'static) {
    *ON_BLOCK.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(act));
}

/// A tcp conv allocation tracked to close at scope end.
fn alloc_tcp_conv() -> (usize, ConvGuard) {
    let id = crate::devip::conv::conv_alloc(Proto::Tcp).expect("pin: tcp clone allocates");
    (id, ConvGuard(Proto::Tcp, id))
}

/// Snapshot a tcp conv for the pins: (state, laddr, lport, raddr, rport,
/// hangup-present, pool depth, estab-marked).
#[allow(clippy::type_complexity)]
fn tcp_conv_snapshot(id: usize) -> (ConvState, [u8; 16], u16, [u8; 16], u16, bool, Option<usize>, bool) {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let c = &t.table(Proto::Tcp)[id];
    (
        c.state,
        c.laddr,
        c.lport,
        c.raddr,
        c.rport,
        c.hangup.is_some(),
        if c.pools.is_empty() { None } else { Some(c.pools.iter().map(|p| p.members().len()).sum()) },
        c.estab,
    )
}

/// The announcing conv's pool member count still in Listen (None = no pool).
fn tcp_pool_listening(id: usize) -> Option<usize> {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let c = &t.table(Proto::Tcp)[id];
    if c.pools.is_empty() {
        None
    } else {
        Some(c.pools.iter().map(|p| p.listening_count()).sum())
    }
}

/// The live smoltcp state of the conv's socket (None = socket-less).
fn tcp_sock_state(id: usize) -> Option<tcp::State> {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let h = t.table(Proto::Tcp)[id].sock?;
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin: stack installed");
    Some(core.sockets.get::<tcp::Socket>(h).state())
}

/// The listen-file chan for an announced tcp conv (the spawn pin's shape).
fn tcp_listen_chan(id: usize) -> crate::dat::Chan {
    let q = crate::devip::qid(Proto::Tcp.index(), id as u64, crate::devip::QLISTEN);
    crate::dat::Chan::new(
        crate::dat::DEV_IP,
        crate::dat::Qid { path: q, vers: 0, typ: crate::dat::QTFILE },
        crate::dat::OREAD,
    )
}

/// The scripted peer's ISN for the connect-bridge pins.
const PEER_ISN: i32 = 7000;

/// Drive a conv-level `connect <PEER!port>` through the scripted peer:
/// the SYN-ACK is injected from inside the connect's own first block (the
/// park proof — the answer cannot land until the file path blocks).
/// Returns the local ISN parsed from the captured SYN.
fn scripted_connect(id: usize, remote_port: u16) -> i32 {
    let base = tx_count();
    let before = block_count();
    set_on_block(move || {
        // The connect's first drive emitted the SYN; the block means the
        // path PARKED — answer it now.
        let syn = tx_tcp(tx_count() - 1);
        assert!(syn.syn && syn.ack.is_none(), "pin (connect): the SYN left before the park's answer");
        push_rx(tcp4_frame(PEER, GUEST, remote_port, syn.sport, PEER_ISN, Some(syn.seq + 1), TcpControl::Syn, &[]));
    });
    let cmd = format!("connect 10.0.0.2!{remote_port}").into_bytes();
    proto::ctl_write(Proto::Tcp, id, &cmd).expect("pin (connect): the ctl connect succeeds");
    assert!(
        block_count() > before,
        "pin (connect): the connect BLOCKED — the answer fired from inside the park (P-K)"
    );
    let syn = (base..tx_count())
        .map(tx_tcp)
        .find(|l| l.syn && l.ack.is_none() && l.dport == remote_port)
        .expect("pin (connect): the captured SYN");
    assert_eq!((syn.src, syn.dst), (GUEST, PEER), "pin (connect): the SYN's addresses");
    syn.seq
}

// ---------------------------------------------------------------------------
// Pin: the state rename table (contract §5.2 — every arm, a pure 1:1 rename).
// ---------------------------------------------------------------------------

#[test]
fn tcp_state_rename_table_is_devip_exact() {
    assert_eq!(proto::tcp_state_name(tcp::State::Closed), b"Closed");
    assert_eq!(proto::tcp_state_name(tcp::State::Listen), b"Listen");
    assert_eq!(proto::tcp_state_name(tcp::State::SynSent), b"Syn_sent");
    assert_eq!(proto::tcp_state_name(tcp::State::SynReceived), b"Syn_received");
    assert_eq!(proto::tcp_state_name(tcp::State::Established), b"Established");
    assert_eq!(proto::tcp_state_name(tcp::State::FinWait1), b"Finwait1");
    assert_eq!(proto::tcp_state_name(tcp::State::FinWait2), b"Finwait2");
    assert_eq!(proto::tcp_state_name(tcp::State::CloseWait), b"Close_wait");
    assert_eq!(proto::tcp_state_name(tcp::State::Closing), b"Closing");
    assert_eq!(proto::tcp_state_name(tcp::State::LastAck), b"Last_ack");
    assert_eq!(proto::tcp_state_name(tcp::State::TimeWait), b"Time_wait");
}

// ---------------------------------------------------------------------------
// Pin: the P-K blocking-connect bridge.
// ---------------------------------------------------------------------------

#[test]
fn tcp_connect_blocks_until_established_then_connected() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    scripted_connect(id, 1234);
    let snap = tcp_conv_snapshot(id);
    assert_eq!(snap.0, ConvState::Connected, "pin (connect): Connected at the file level");
    assert_eq!(snap.3, mapped(PEER), "pin (connect): raddr recorded");
    assert_eq!(snap.4, 1234, "pin (connect): rport recorded");
    assert!(snap.2 != 0, "pin (connect): a local port was assigned");
    assert!(snap.7, "pin (connect): the bridge observed Established (CurrEstab bookkeeping)");
    assert_eq!(tcp_sock_state(id), Some(tcp::State::Established));
    // The seam's wake fired for the parked connecter (the waker bridge —
    // set_state(Established) on the SYN-ACK ingest wakes the recv waker).
    assert!(take_wake_log().contains(&STUB_PID), "pin (connect): the waker bridge woke the parker");
}

#[test]
fn tcp_connect_rst_mid_syn_maps_econrefused() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    let base = tx_count();
    set_on_block(move || {
        let syn = tx_tcp(tx_count() - 1);
        assert!(syn.syn, "pin (rst): the SYN left before the park's answer");
        // RST the SYN (RST|ACK acking isn+1 — smoltcp's SynSent RST
        // acceptance).
        push_rx(tcp4_frame(PEER, GUEST, 1234, syn.sport, 0, Some(syn.seq + 1), TcpControl::Rst, &[]));
    });
    let err = proto::ctl_write(Proto::Tcp, id, b"connect 10.0.0.2!1234").err().expect("pin (rst): the error");
    assert_eq!(err, "connection refused", "pin (rst): the donor's Econrefused mapping");
    // The donor's Fsconnected(c, reason) shape: the conv is left Connected
    // at the file level with the socket dead and the reason hung on it
    // (the err file carries the reason per contract §3).
    let snap = tcp_conv_snapshot(id);
    assert_eq!(snap.0, ConvState::Connected, "pin (rst): the Fsconnected failure shape");
    assert!(snap.5, "pin (rst): the hangup recorded");
    assert!(proto::tcp_read_data(id, &mut [0u8; 8]).is_err(), "pin (rst): reads error on the hung conv");
    assert!(proto::tcp_write_data(id, b"x").is_err(), "pin (rst): writes error on the hung conv");
    let _ = base;
}

#[test]
fn tcp_connect_deadline_expiry_maps_etimedout() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    set_on_block(move || {
        // Fast-forward past the bridge's connect deadline (smoltcp
        // retransmits forever — the Etimedout mapping is the bridge's own
        // deadline); the tick sweep's wake is the guest's wake path for
        // the parked waiter (exercised here for shape fidelity).
        set_ticks(120_001);
        stack::tick_check(120_001);
    });
    let err = proto::ctl_write(Proto::Tcp, id, b"connect 10.0.0.2!1234").err().expect("pin (timeout): the error");
    assert_eq!(err, "connection timed out", "pin (timeout): the donor's Etimedout mapping");
    let snap = tcp_conv_snapshot(id);
    assert!(snap.5, "pin (timeout): the reason hung on the conv");
    assert_eq!(tcp_sock_state(id), None, "pin (timeout): the half-open socket is gone");
}

// ---------------------------------------------------------------------------
// A peer can write and close before connect returns. CloseWait with
// unread bytes is a completed handshake, not a reason to wait for timeout.
// ---------------------------------------------------------------------------

/// Connect conv `id` to `remote_port` on the scripted peer, whose answer
/// from inside the park is the whole exchange at once: the SYN-ACK, its
/// `payload` bytes and its FIN, driven there — the server that wrote and
/// closed before the connect looked again.  Bounded: under a connect that
/// waits for `Established` alone the socket is CloseWait for ever, so a
/// thread of the pin moves the stub clock past the connect's deadline two
/// seconds in — unless the connect is done by then.
fn connect_peer_closes_at_once(id: usize, remote_port: u16, payload: &[u8]) -> Result<(), String> {
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let done2 = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if !done2.load(Ordering::SeqCst) {
            set_ticks(120_001);
        }
    });
    let payload = payload.to_vec();
    set_on_block(move || {
        let syn = tx_tcp(tx_count() - 1);
        assert!(
            syn.syn && syn.ack.is_none(),
            "pin (closed-at-once): the SYN left before the park's answer"
        );
        let ack = Some(syn.seq + 1);
        push_rx(tcp4_frame(
            PEER,
            GUEST,
            remote_port,
            syn.sport,
            PEER_ISN,
            ack,
            TcpControl::Syn,
            &[],
        ));
        push_rx(tcp4_frame(
            PEER,
            GUEST,
            remote_port,
            syn.sport,
            PEER_ISN + 1,
            ack,
            TcpControl::None,
            &payload,
        ));
        push_rx(tcp4_frame(
            PEER,
            GUEST,
            remote_port,
            syn.sport,
            PEER_ISN + 1 + payload.len() as i32,
            ack,
            TcpControl::Fin,
            &[],
        ));
        stack::drive_stack();
        // The premise, in the park: the handshake done, the bytes in and
        // the peer's FIN — the socket is past Established.
        let state = tcp_sock_state(id);
        assert_eq!(
            state,
            Some(tcp::State::CloseWait),
            "pin (closed-at-once): the peer's bytes and FIN landed — {state:?}"
        );
    });
    let dial = format!("connect {PEER}!{remote_port}");
    let answer =
        proto::ctl_write(Proto::Tcp, id, &dial.into_bytes()).map(|_| ()).map_err(|e| e.to_string());
    done.store(true, Ordering::SeqCst);
    answer
}

#[test]
fn tcp_connect_returns_when_the_peer_closed_before_the_connect_did() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    let payload: Vec<u8> = (0..777u32).map(|i| i as u8).collect();
    let answer = connect_peer_closes_at_once(id, 1260, &payload);
    assert_eq!(
        answer,
        Ok(()),
        "pin (closed-at-once): the connect returns — the handshake was over, whatever the peer has done since"
    );
    let snap = tcp_conv_snapshot(id);
    assert_eq!(snap.0, ConvState::Connected, "pin (closed-at-once): Connected at the file level");
    assert!(
        snap.7,
        "pin (closed-at-once): the bridge observed the establishment (CurrEstab bookkeeping)"
    );
    assert!(!snap.5, "pin (closed-at-once): no reason hung on the conv");
    assert_eq!(
        tcp_sock_state(id),
        Some(tcp::State::CloseWait),
        "pin (closed-at-once): the socket is kept, the peer's close in it"
    );
    // The bytes the peer wrote are the read's, and its FIN the read's end.
    let mut got = alloc::vec![0u8; payload.len()];
    let n = proto::tcp_read_data(id, &mut got).expect("pin (closed-at-once): the read");
    assert_eq!(
        &got[..n as usize],
        &payload[..],
        "pin (closed-at-once): the peer's bytes, in order"
    );
    assert_eq!(
        proto::tcp_read_data(id, &mut got),
        Ok(0),
        "pin (closed-at-once): the end of the stream"
    );
}

#[test]
fn the_handshake_is_over_in_every_state_past_established() {
    for s in [
        tcp::State::Established,
        tcp::State::FinWait1,
        tcp::State::FinWait2,
        tcp::State::CloseWait,
        tcp::State::Closing,
        tcp::State::TimeWait,
        tcp::State::LastAck,
    ] {
        assert!(
            proto::tcp_handshake_over(s),
            "pin (handshake-over): {s:?} is a connection that was established"
        );
    }
    for s in [tcp::State::Closed, tcp::State::Listen, tcp::State::SynSent, tcp::State::SynReceived]
    {
        assert!(
            !proto::tcp_handshake_over(s),
            "pin (handshake-over): {s:?} is no established connection"
        );
    }
}

// ---------------------------------------------------------------------------
// Pin: the P-A accept pool at the conv level (announce → SYNs → listen pop).
// ---------------------------------------------------------------------------

#[test]
fn tcp_announce_builds_contract_depth_pool_and_listen_pops_oldest() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, id, b"announce 7").expect("pin (pool): announce");
    let snap = tcp_conv_snapshot(id);
    assert_eq!(snap.0, ConvState::Announced, "pin (pool): Announced");
    assert_eq!(snap.2, 7, "pin (pool): the announced port");
    assert_eq!(
        snap.6,
        Some(stack::ACCEPT_POOL_DEPTH),
        "pin (pool): the pool builds at the contract-doc depth (128, §12.3)"
    );
    assert_eq!(tcp_pool_listening(id), Some(128), "pin (pool): all members Listen");

    // Two scripted SYNs occupy TWO members (pin (d)'s demux shape, here
    // through the conv announce).
    push_rx(tcp4_frame(PEER, GUEST, 1111, 7, 500, None, TcpControl::Syn, &[]));
    push_rx(tcp4_frame(PEER2, GUEST, 2222, 7, 600, None, TcpControl::Syn, &[]));
    stack::drive_stack();
    assert_eq!(tcp_pool_listening(id), Some(126), "pin (pool): two SYNs occupied two members");

    // The listen-file open pops the OLDEST connected member as the NEW
    // conv (the returned chan names the new conv's ctl).
    let nc = crate::devip::open(&tcp_listen_chan(id), crate::dat::OREAD).expect("pin (pool): listen open");
    let nid = ((nc.qid.path >> 5) & 0xfff) as usize;
    assert_ne!(nid, id, "pin (pool): the pop materialized a NEW conv");
    let nsnap = tcp_conv_snapshot(nid);
    assert_eq!(nsnap.0, ConvState::Connected, "pin (pool): the accepted conv is Connected");
    assert_eq!(nsnap.3, mapped(PEER), "pin (pool): the oldest call's raddr");
    assert_eq!(nsnap.4, 1111, "pin (pool): the oldest call's rport");
    assert_eq!(nsnap.2, 7, "pin (pool): the accepted conv's lport is the announced one");
    // The pool refilled to depth — with the pending second call still
    // occupying its member: 128 members, 127 Listen + 1 SynReceived.
    assert_eq!(tcp_conv_snapshot(id).6, Some(128), "pin (pool): refilled to depth");
    assert_eq!(tcp_pool_listening(id), Some(127), "pin (pool): refill + the pending second call");
    // The second SYN's member pops next; its refill tops the pool to
    // 128 all-Listen.
    let nc2 = crate::devip::open(&tcp_listen_chan(id), crate::dat::OREAD).expect("pin (pool): second listen");
    let nid2 = ((nc2.qid.path >> 5) & 0xfff) as usize;
    assert_eq!(tcp_conv_snapshot(nid2).3, mapped(PEER2), "pin (pool): the second call's quad");
    assert_eq!(tcp_conv_snapshot(id).6, Some(128), "pin (pool): depth after the second refill");
    assert_eq!(tcp_pool_listening(id), Some(128), "pin (pool): all-Listen after both pops");
    crate::devip::close(&nc);
    crate::devip::close(&nc2);

    // A listen open against a non-announced conv errors "not announced".
    let (other, _g2) = alloc_tcp_conv();
    let err = crate::devip::open(&tcp_listen_chan(other), crate::dat::OREAD).err().expect("pin (pool): the error");
    assert_eq!(err, "not announced", "pin (pool): the donor's listen gate");
}

#[test]
fn tcp_listen_hangup_during_parked_wait_errors() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, id, b"announce 8").expect("pin (listen-hangup): announce");
    let before = block_count();
    // The listen parks (no incoming call); the hangup ctl lands from
    // INSIDE the park — the donor's qisclosed(cv->rq) arm errors the
    // sleeper "listen hungup".
    set_on_block(move || {
        proto::ctl_write(Proto::Tcp, id, b"hangup").expect("pin (listen-hangup): the hangup ctl");
    });
    let err = crate::devip::open(&tcp_listen_chan(id), crate::dat::OREAD).err().expect("pin (listen-hangup): the error");
    assert_eq!(err, "listen hungup", "pin (listen-hangup): the donor's error");
    assert!(block_count() > before, "pin (listen-hangup): the listen PARKED before the hangup");
    assert!(take_wake_log().contains(&STUB_PID), "pin (listen-hangup): the hangup woke the parker");
}

// ---------------------------------------------------------------------------
// Pin: the P-L close/hangup/hangupxmit wire shapes.
// ---------------------------------------------------------------------------

#[test]
fn tcp_close_hangup_hangupxmit_wire_shapes() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();

    // `close` → a FIN on the wire (smoltcp close()).
    let (a, _ga) = alloc_tcp_conv();
    let isn_a = scripted_connect(a, 1234);
    let base = tx_count();
    proto::ctl_write(Proto::Tcp, a, b"close").expect("pin (close): the verb");
    stack::drive_stack();
    let fin = (base..tx_count())
        .map(tx_tcp)
        .find(|l| l.fin)
        .expect("pin (close): a FIN left after the verb");
    assert_eq!(fin.seq, isn_a + 1, "pin (close): the FIN follows the handshake sequence");
    assert_eq!(tcp_sock_state(a), Some(tcp::State::FinWait1));

    // `hangup` → an RST on the wire (smoltcp abort(): "one reset packet
    // will be sent" — socket/tcp.rs).
    let (b, _gb) = alloc_tcp_conv();
    scripted_connect(b, 1235);
    let base = tx_count();
    proto::ctl_write(Proto::Tcp, b, b"hangup").expect("pin (hangup): the verb");
    stack::drive_stack();
    assert!(
        (base..tx_count()).map(tx_tcp).any(|l| l.rst),
        "pin (hangup): an RST left after the verb"
    );
    assert_eq!(tcp_sock_state(b), Some(tcp::State::Closed));

    // `hangupxmit` → close-after-TX-drain (P-L): with unacked data queued,
    // the FIN's sequence number comes AFTER the data (smoltcp's egress
    // emits FIN only once the segment covers the buffer's tail).
    let (c, _gc) = alloc_tcp_conv();
    let isn_c = scripted_connect(c, 1237);
    let base = tx_count(); // the data frame rides this window too
    proto::tcp_write_data(c, b"drain-me").expect("pin (hangupxmit): the write queues");
    proto::ctl_write(Proto::Tcp, c, b"hangupxmit").expect("pin (hangupxmit): the verb");
    stack::drive_stack();
    let legs: Vec<TcpLeg> = (base..tx_count()).map(tx_tcp).collect();
    let fin = legs.iter().find(|l| l.fin).expect("pin (hangupxmit): a FIN left");
    assert_eq!(
        fin.seq,
        isn_c + 1 + 8,
        "pin (hangupxmit): the FIN is sequenced AFTER the 8 queued bytes (close-after-drain)"
    );
    // The queued data itself went out before the FIN's position.
    assert!(
        legs.iter().any(|l| l.payload == b"drain-me"),
        "pin (hangupxmit): the queued data was transmitted"
    );
}

// ---------------------------------------------------------------------------
// Last-close FIN delivery and socket linger.
// smoltcp's close() only TRANSITIONS the state machine (FIN queued
// internally): removing the socket from the set in the same breath destroys
// the FIN before any poll can emit it (the peer never sees EOF) and drops
// any queued-but-unsent TX tail.  The donor's tcb survives closeconv until
// the close handshake completes/ages out; the seam's linger list is that
// shape: the closed conv's socket stays IN the SocketSet until
// State::Closed, then the drive reaps it.
// ---------------------------------------------------------------------------

#[test]
fn tcp_conv_close_lingers_the_socket_until_closed() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    let isn = scripted_connect(id, 1240);
    let base = tx_count();

    // The LAST close (the fd path — Harvey programs close fds on exit;
    // distinct from the `close` VERB pinned above): the FIN must leave,
    // and the socket must LINGER in the seam mid-close.
    crate::devip::conv::conv_close(Proto::Tcp, id);
    let fin = (base..tx_count())
        .map(tx_tcp)
        .find(|l| l.fin)
        .expect("pin (linger): the last close emits the FIN");
    assert_eq!(fin.seq, isn + 1, "pin (linger): the FIN follows the handshake sequence");
    let handle = {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (linger): stack installed");
        assert_eq!(core.linger.len(), 1, "pin (linger): the closed conv's socket lingers");
        let h = core.linger[0];
        assert_eq!(
            core.sockets.get::<tcp::Socket>(h).state(),
            tcp::State::FinWait1,
            "pin (linger): the lingered socket is mid-close, not destroyed"
        );
        h
    };

    // The peer ACKs our FIN and closes its side too: the close handshake
    // completes (our ACK leaves), the socket lands in TimeWait — still
    // parked (the donor's tcb frees only when the close AGES OUT).
    push_rx(tcp4_frame(PEER, GUEST, 1240, fin.sport, PEER_ISN + 1, Some(isn + 2), TcpControl::Fin, &[]));
    stack::drive_stack();
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (linger): stack installed");
        assert_eq!(
            core.sockets.get::<tcp::Socket>(handle).state(),
            tcp::State::TimeWait,
            "pin (linger): the completed handshake lands in TimeWait"
        );
        assert_eq!(core.linger.len(), 1, "pin (linger): TimeWait still lingers");
    }

    // The close timer ages the socket out (smoltcp's CLOSE_DELAY = 10 s,
    // driven by the seam's poll legs — the stub clock jumps it): the next
    // drive reaps the socket from the set entirely.
    set_ticks(10_001);
    stack::drive_stack();
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (linger): stack installed");
        assert!(core.linger.is_empty(), "pin (linger): the Closed socket is reaped");
        assert_eq!(core.sockets.iter().count(), 0, "pin (linger): the SocketSet slot frees");
    }
}

// ---------------------------------------------------------------------------
// Pin: a connection on a four-tuple a LINGERING socket still holds takes
// the tuple over — from either side's socket.  smoltcp hands a segment to
// the first socket whose four-tuple matches, and a closed conversation's
// socket lingers for the close handshake's end (ten seconds in TimeWait)
// with no conversation left for the port picker to see — so a local port
// handed out again had every SYN of its new connection swallowed by the
// old socket, and the connect answered at its fourth retransmission
// (fifteen seconds per reused port, read in a held guest).  The connect
// evicts the lingering sockets outright: nothing owns them, and an abort
// would send an RST into the new connection's own socket.  The old socket
// may be either side's: on the loopback both ends are this kernel's, and
// one connection's two endpoints are the new one's, whichever way round
// (the guest's stall was the called side's — the server, which closed
// first; the first form of the fix looked one way round, so the first of
// these two pins passed and the guest kept stalling).
// ---------------------------------------------------------------------------

/// Connect conv `id` to `remote_port` on `remote` FROM local port
/// `lport` (the dial's local half stands in for the picker's hand-out),
/// with the scripted peer's answer from inside the park.  Bounded: a
/// connect whose answer is swallowed parks for ever under the stub block,
/// so a thread of the pin moves the stub clock past the connect's deadline
/// two seconds in — unless the connect is done by then.
fn connect_from_local_port(
    id: usize,
    remote: Ipv4Address,
    lport: u16,
    remote_port: u16,
) -> Result<(), String> {
    let done = std::sync::Arc::new(AtomicBool::new(false));
    let done2 = done.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(2));
        if !done2.load(Ordering::SeqCst) {
            set_ticks(120_001);
        }
    });
    set_on_block(move || {
        let syn = tx_tcp(tx_count() - 1);
        assert!(syn.syn && syn.ack.is_none(), "pin (tuple): the SYN left before the park's answer");
        push_rx(tcp4_frame(
            remote,
            GUEST,
            remote_port,
            syn.sport,
            PEER_ISN + 500,
            Some(syn.seq + 1),
            TcpControl::Syn,
            &[],
        ));
    });
    let dial = format!("connect {remote}!{remote_port} {lport}");
    let answer =
        proto::ctl_write(Proto::Tcp, id, &dial.into_bytes()).map(|_| ()).map_err(|e| e.to_string());
    done.store(true, Ordering::SeqCst);
    answer
}

/// The sockets left in the linger list and in the set.
fn sockets_left() -> (usize, usize) {
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin (tuple): stack installed");
    (core.linger.len(), core.sockets.iter().count())
}

#[test]
fn tcp_connect_on_a_lingering_four_tuple_takes_the_tuple_over() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    // A connection, then its close: the FIN leaves, the peer ACKs it and
    // closes too, and THIS side's socket parks in TimeWait.
    let (id, _guard) = alloc_tcp_conv();
    let isn = scripted_connect(id, 1250);
    crate::devip::conv::conv_close(Proto::Tcp, id);
    let fin = tx_tcp(tx_count() - 1);
    assert!(fin.fin, "pin (tuple): the last close emits the FIN");
    push_rx(tcp4_frame(
        PEER,
        GUEST,
        1250,
        fin.sport,
        PEER_ISN + 1,
        Some(isn + 2),
        TcpControl::Fin,
        &[],
    ));
    stack::drive_stack();
    let handle = {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (tuple): stack installed");
        assert_eq!(core.linger.len(), 1, "pin (tuple): the closed conversation's socket lingers");
        let h = core.linger[0];
        assert_eq!(
            core.sockets.get::<tcp::Socket>(h).state(),
            tcp::State::TimeWait,
            "pin (tuple): in TimeWait"
        );
        h
    };
    // The local port again: the picker sees conversations alone, and the
    // lingering socket has none.
    let (id2, _guard2) = alloc_tcp_conv();
    let answer = connect_from_local_port(id2, PEER, fin.sport, 1250);
    let (lingering, in_set) = sockets_left();
    assert!(
        lingering == 0 && in_set == 1,
        "pin (tuple): the lingering socket left the linger list — lingering={lingering} in_set={in_set} the connect answered {answer:?}"
    );
    assert_eq!(answer, Ok(()), "pin (tuple): the connect succeeds on the taken-over tuple");
    assert_eq!(tcp_sock_state(id2), Some(tcp::State::Established), "pin (tuple): established");
    let _ = handle;
}

#[test]
fn tcp_connect_takes_the_four_tuple_over_from_the_peer_side_too() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    // The OTHER side's lingering socket, on the loopback (the guest's
    // venue, where one kernel holds both ends): the caller at the guest's
    // own address called from `peer_port`, the called side closed first,
    // and ITS socket parks in TimeWait with the two endpoints a new call
    // FROM `peer_port` has the other way round.  (At a remote peer the
    // lingering socket is the peer's kernel's, not this one's.)
    let peer_port = 49152u16;
    let server = add_tcp_socket();
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin (tuple): stack installed");
        core.sockets.get_mut::<tcp::Socket>(server).listen(1251).expect("pin (tuple): listen");
    }
    let base = tx_count();
    push_rx(tcp4_frame(GUEST, GUEST, peer_port, 1251, PEER_ISN, None, TcpControl::Syn, &[]));
    stack::drive_stack();
    let syn_ack = (base..tx_count())
        .map(tx_tcp)
        .find(|l| l.syn && l.ack.is_some())
        .expect("pin (tuple): the SYN-ACK left");
    push_rx(tcp4_frame(
        GUEST,
        GUEST,
        peer_port,
        1251,
        PEER_ISN + 1,
        Some(syn_ack.seq + 1),
        TcpControl::None,
        &[],
    ));
    stack::drive_stack();
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin (tuple): stack installed");
        let s = core.sockets.get_mut::<tcp::Socket>(server);
        assert_eq!(
            s.state(),
            tcp::State::Established,
            "pin (tuple): the incoming call established"
        );
        s.close();
        core.linger.push(server);
    }
    stack::drive_stack();
    push_rx(tcp4_frame(
        GUEST,
        GUEST,
        peer_port,
        1251,
        PEER_ISN + 1,
        Some(syn_ack.seq + 2),
        TcpControl::Fin,
        &[],
    ));
    stack::drive_stack();
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (tuple): stack installed");
        assert_eq!(
            core.sockets.get::<tcp::Socket>(server).state(),
            tcp::State::TimeWait,
            "pin (tuple): the called side's socket parks in TimeWait"
        );
        assert_eq!(core.linger, std::vec![server], "pin (tuple): it lingers");
    }
    // A new call from the caller's old port to the port that was
    // listened on: the two endpoints, the other way round.
    let (id, _guard) = alloc_tcp_conv();
    let answer = connect_from_local_port(id, GUEST, peer_port, 1251);
    let (lingering, in_set) = sockets_left();
    assert!(
        lingering == 0 && in_set == 1,
        "pin (tuple): the other side's lingering socket left the linger list — lingering={lingering} in_set={in_set} the connect answered {answer:?}"
    );
    assert_eq!(answer, Ok(()), "pin (tuple): the connect succeeds on the taken-over tuple");
    assert_eq!(tcp_sock_state(id), Some(tcp::State::Established), "pin (tuple): established");
}

// ---------------------------------------------------------------------------
// TCP GC under clone pressure hangs up stale conversations
// (the donor's tcpgc → localclose: qhangup + wake, slot ownership
// unchanged) and the cloner gets Enodev; an in-use slot is NEVER reset and
// handed out (that aliased the victim's open fds onto the cloner's fresh
// conversation — reads/writes crossing conversations, and the victim's
// eventual close resetting the live conv out from under its owner).
// ---------------------------------------------------------------------------

#[test]
fn tcp_gc_hangs_up_stale_convs_but_never_steals_an_in_use_slot() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    // Fill all NCONV slots: each conv connected to the scripted peer,
    // then hangup-aborted — the socket fully Closed with inuse = 1 (the
    // common "read EOF, fd not yet closed" shape).
    let mut guards = Vec::new();
    for i in 0..crate::devip::conv::NCONV {
        let (id, g) = alloc_tcp_conv();
        scripted_connect(id, 1400 + i as u16);
        proto::ctl_write(Proto::Tcp, id, b"hangup").expect("pin (gc): hangup aborts");
        assert_eq!(tcp_sock_state(id), Some(tcp::State::Closed), "pin (gc): the aborted socket is Closed");
        guards.push(g);
    }
    // Clone pressure: the gc hangs the stale convs up (never steals) and
    // the retried scan still finds every slot in use → Enodev.
    let e = crate::devip::conv::conv_alloc(Proto::Tcp).expect_err("pin (gc): a full table is Enodev");
    assert_eq!(e, "no free devices", "pin (gc): the donor's exhaustion error");
    // The victim's conversation survives the gc (no reset-and-hand-out)
    // with the hangup recorded (localclose's qhangup).
    let snap = tcp_conv_snapshot(0);
    assert_eq!(snap.0, ConvState::Connected, "pin (gc): the victim's state survives the gc");
    assert_eq!(snap.3, mapped(PEER), "pin (gc): the victim's quad survives the gc");
    assert!(snap.5, "pin (gc): the gc's hangup marker stands");
    // The slot frees at the OWNER's close: close conv 3, re-clone, get 3.
    crate::devip::conv::conv_close(Proto::Tcp, 3);
    let id = crate::devip::conv::conv_alloc(Proto::Tcp).expect("pin (gc): the owner's close freed the slot");
    assert_eq!(id, 3, "pin (gc): the freed slot is the reusable one");
    guards.push(ConvGuard(Proto::Tcp, id));
}

// ---------------------------------------------------------------------------
// Pin: P-M stats honesty — a full scripted echo exchange moves the bridge-
// maintained counters; the stats file is the contract's 28-tag format; the
// status line carries a devip state name.  The scripted device CAPTURES TX
// (never loops), so BLOCK_RELAY makes every block relay new captures back
// as RX — the handshake and the data legs complete inside the real
// blocking paths.
// ---------------------------------------------------------------------------

#[test]
fn tcp_full_exchange_moves_the_stats_counters() {
    let _serial = fresh_scripted_stack();
    RELAYED.store(0, Ordering::Relaxed);
    set_guest_addr();
    let base_active = proto::TCP_STATS[proto::TCPSTAT_ACTIVE_OPENS].load(Ordering::Relaxed);
    let base_passive = proto::TCP_STATS[proto::TCPSTAT_PASSIVE_OPENS].load(Ordering::Relaxed);
    let base_in = proto::TCP_STATS[proto::TCPSTAT_IN_SEGS].load(Ordering::Relaxed);
    let base_out = proto::TCP_STATS[proto::TCPSTAT_OUT_SEGS].load(Ordering::Relaxed);

    // The server announces; the client connects through the bridge with
    // the block-time relay carrying every leg (SYN → the pool member;
    // SYN-ACK → the client; ACK → the member: Established both ends).
    BLOCK_RELAY.store(true, Ordering::Relaxed);
    let (sid, _gs) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, sid, b"announce 9").expect("pin (stats): announce");
    let (cid, _gc) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, cid, b"connect 10.0.0.1!9").expect("pin (stats): the connect completes over the relay");
    // The client's ACK may sit captured-but-unrelayed when the connect
    // returns; one explicit relay+drive settles the member at Established.
    relay_new_tx();
    stack::drive_stack();

    // The listen open pops the Established member as the new conv.
    let nc = crate::devip::open(&tcp_listen_chan(sid), crate::dat::OREAD).expect("pin (stats): listen pops");
    let nid = ((nc.qid.path >> 5) & 0xfff) as usize;
    assert_eq!(tcp_sock_state(nid), Some(tcp::State::Established), "pin (stats): the accepted conv is Established");

    // The echo exchange — the reads' own pre-block drives + the block-time
    // relay move the payloads; both ends use the REAL blocking file paths.
    proto::tcp_write_data(cid, b"ping").expect("pin (stats): client write");
    let mut buf = [0u8; 64];
    let n = proto::tcp_read_data(nid, &mut buf).expect("pin (stats): server read") as usize;
    assert_eq!(&buf[..n], b"ping", "pin (stats): the server got the payload");
    proto::tcp_write_data(nid, b"pong").expect("pin (stats): server write");
    let n = proto::tcp_read_data(cid, &mut buf).expect("pin (stats): client read") as usize;
    assert_eq!(&buf[..n], b"pong", "pin (stats): the client got the echo");
    BLOCK_RELAY.store(false, Ordering::Relaxed);

    // The bridge-observed counters moved (P-M: no zeros-forever stats file).
    assert_eq!(
        proto::TCP_STATS[proto::TCPSTAT_ACTIVE_OPENS].load(Ordering::Relaxed),
        base_active + 1,
        "pin (stats): ActiveOpens"
    );
    assert_eq!(
        proto::TCP_STATS[proto::TCPSTAT_PASSIVE_OPENS].load(Ordering::Relaxed),
        base_passive + 1,
        "pin (stats): PassiveOpens"
    );
    assert_eq!(
        proto::TCP_STATS[proto::TCPSTAT_IN_SEGS].load(Ordering::Relaxed),
        base_in + 2,
        "pin (stats): InSegs (one per recv completion)"
    );
    assert_eq!(
        proto::TCP_STATS[proto::TCPSTAT_OUT_SEGS].load(Ordering::Relaxed),
        base_out + 2,
        "pin (stats): OutSegs (one per send completion)"
    );

    // The stats file: the contract's 28 tagged "Name: N" lines (§5.3).
    let stats = proto::tcp_stats();
    let text = std::string::String::from_utf8(stats).expect("pin (stats): utf8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 28, "pin (stats): the 28-tag contract format");
    assert!(lines.iter().all(|l| l.contains(": ")), "pin (stats): every line tagged");
    for tag in ["ActiveOpens", "PassiveOpens", "CurrEstab", "InSegs", "OutSegs", "OutRsts"] {
        assert!(text.contains(&format!("{tag}: ")), "pin (stats): the {tag} line");
    }

    // The status line: the contract's §5.2 format with a devip state name
    // (the zero-mapped tail per the contract's field-mapping rule).
    let status = proto::status(Proto::Tcp, cid);
    let status = std::string::String::from_utf8(status).expect("pin (stats): status utf8");
    assert!(status.starts_with("Established qin "), "pin (stats): the state name leads, got {status:?}");
    assert!(
        status.ends_with(
            " rq 0.0 srtt 0 mdev 0 sst 0 cwin 0 swin 0>>0 rwin 0>>0 qscale 0 timer.start 0 timer.count 0 rerecv 0 katimer.start 0 katimer.count 0\n"
        ),
        "pin (stats): the contract's zero-mapped tail, got {status:?}"
    );
    crate::devip::close(&nc);
}

// ---------------------------------------------------------------------------
// SConn's SC_write sends a 2-byte count immediately followed by the
// payload. The real loopback core must deliver both writes in order
// without a clock advance. A park would mean the second write or the
// ACK it needs is still waiting for a timer drive.
#[test]
fn tcp_two_write_client_pattern_round_trips() {
    use crate::devip::phyadapt::LoopbackDev;
    let _serial = fresh_scripted_stack();
    stack::install_test_stack(StackCore::new_loopback(LoopbackDev::new()));
    // the venue's loopback address (netaddr.rc's `add 127.0.0.1 255.0.0.0')
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin (two_write): core installed");
        core.iface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(127, 0, 0, 1), 8)))
                .expect("pin (two_write): addr fits");
        });
    }

    let (sid, _gsrv) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, sid, b"announce 5356").expect("pin (two_write): announce");
    let (cid, _gcli) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, cid, b"connect 127.0.0.1!5356").expect("pin (two_write): connect");
    let nc = crate::devip::open(&tcp_listen_chan(sid), crate::dat::OREAD).expect("pin (two_write): listen pops");
    let nid = ((nc.qid.path >> 5) & 0xfff) as usize;
    assert_eq!(
        tcp_sock_state(nid),
        Some(tcp::State::Established),
        "pin (two_write): the accepted conv is Established"
    );

    // The donor's count frame (SSL-style: 0x80 | len>>8, len) and a
    // 31-byte payload.
    let count = [0x80u8, 31u8];
    let payload = [0xa5u8; 31];

    // The park bound (armed AFTER the handshake legs — they never park
    // on loopback; the reads below are its only tenants).
    set_on_block(|| {
        panic!(
            "pin (two_write): the peer's read PARKED — the two-write pattern was not delivered \
             (the Nagle/delayed-ACK hold: the payload write sits in the tx queue and no parked \
             proc can ever drive its release; the 18-07 mechanism record)"
        );
    });

    // The client's two writes through the REAL tcp_write_data path —
    // back-to-back, exactly as SC_write issues them.
    proto::tcp_write_data(cid, &count).expect("pin (two_write): the count write");
    proto::tcp_write_data(cid, &payload).expect("pin (two_write): the payload write");

    // Check both writes in order through `tcp_read_data`.
    let mut got_count = [0u8; 2];
    let n1 = proto::tcp_read_data(nid, &mut got_count).expect("pin (two_write): the count read") as usize;
    assert_eq!(n1, 2, "pin (two_write): the count read returns 2");
    assert_eq!(got_count, count, "pin (two_write): the count bytes arrive first, in order");
    let mut got_payload = [0u8; 31];
    let n2 = proto::tcp_read_data(nid, &mut got_payload).expect("pin (two_write): the payload read") as usize;
    assert_eq!(n2, 31, "pin (two_write): the payload read returns 31");
    assert_eq!(got_payload, payload, "pin (two_write): the payload bytes arrive second, in order");
    use crate::devmnt::{ChanIo, MntIo};
    let mut chan = tcp_listen_chan(nid);
    chan.qid.path = crate::devip::qid(Proto::Tcp.index(), nid as u64, crate::devip::QDATA);
    let mut reader = ChanIo { chan };
    assert!(reader.supports_readv());
    proto::tcp_write_data(cid, b"ABdataMAC").unwrap();
    let (mut prefix, mut data, mut mac) = ([0; 2], [0; 4], [0; 4]);
    assert_eq!(reader.readv_deadline(&mut [&mut prefix, &mut data, &mut mac], 50), Ok(9));
    assert_eq!((&prefix, &data, &mac), (b"AB", b"data", b"MAC\0"));
    crate::devip::close(&nc);
}

// ---------------------------------------------------------------------------
// `take_connected` hands the pool member's socket to the accepted
// conversation. Check its options at spawn and after accept, then
// exercise a write larger than POOL_SOCK_BUF through that connection.
// ---------------------------------------------------------------------------

#[test]
fn tcp_pool_members_carry_the_donor_tcp_shape() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, id, b"announce 4242").expect("pin (pool-shape): announce");

    // Walk the REAL conv's pool members (the TABLES → STACK nesting
    // discipline) and pin each socket's shape at spawn: the donor's TCP
    // (`tcp_socket`) mirrored member-for-member — Nagle OFF,
    // ACK delay None, hop limit 255 (§12.8 stays).
    let handles = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        let pools = &t.table(Proto::Tcp)[id].pools;
        assert!(!pools.is_empty(), "pin (pool-shape): the announced conv owns its pool");
        let mut handles = Vec::new();
        for pool in pools {
            assert!(
                !pool.members().is_empty(),
                "pin (pool-shape): the pool spawned members"
            );
            handles.extend_from_slice(pool.members());
        }
        handles
    };
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin (pool-shape): stack installed");
    for h in handles {
        let s = core.sockets.get::<tcp::Socket>(h);
        assert_eq!(
            s.hop_limit(),
            Some(255),
            "pin (pool-shape): hop limit 255 (§12.8, unchanged by the fix)"
        );
        assert!(
            !s.nagle_enabled(),
            "pin (pool-shape): Nagle OFF — the donor's shape at spawn (18-07 mirrored at the pool site)"
        );
        assert_eq!(
            s.ack_delay(),
            None,
            "pin (pool-shape): no delayed ACK — the donor's shape at spawn (18-07 mirrored at the pool site)"
        );
    }
}

#[test]
fn tcp_accepted_connection_keeps_the_donor_shape_for_life() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, id, b"announce 7").expect("pin (accept-shape): announce");
    push_rx(tcp4_frame(PEER, GUEST, 1111, 7, 500, None, TcpControl::Syn, &[]));
    stack::drive_stack();
    let nc = crate::devip::open(&tcp_listen_chan(id), crate::dat::OREAD).expect("pin (accept-shape): listen pops");
    let nid = ((nc.qid.path >> 5) & 0xfff) as usize;
    assert_ne!(nid, id, "pin (accept-shape): the pop materialized a NEW conv");
    assert_eq!(
        tcp_conv_snapshot(nid).0,
        ConvState::Connected,
        "pin (accept-shape): the accepted conv is Connected"
    );

    // The accepted conv's socket IS the popped pool member (for life — no
    // fresh socket ever replaces it): its options are the connection's
    // options.  The take_connected path must inherit the member shape
    // exactly, nothing re-defaults at accept time.  (The ConvGuard closes
    // the popped conv even on a panic — a failed pin must not leak the
    // slot into the gc pin's full-table arithmetic.)
    let _gnid = ConvGuard(Proto::Tcp, nid);
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let h = t.table(Proto::Tcp)[nid]
        .sock
        .expect("pin (accept-shape): the accepted conv owns a socket");
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin (accept-shape): stack installed");
    let s = core.sockets.get::<tcp::Socket>(h);
    assert!(
        !s.nagle_enabled(),
        "pin (accept-shape): the accepted connection carries Nagle OFF for life"
    );
    assert_eq!(
        s.ack_delay(),
        None,
        "pin (accept-shape): the accepted connection carries no delayed ACK for life"
    );
    assert_eq!(s.hop_limit(), Some(255), "pin (accept-shape): hop limit 255 for life");
    drop(g);
    drop(t);
}

#[test]
fn tcp_announced_connection_bulk_write_round_trips() {
    use crate::devip::phyadapt::LoopbackDev;
    let _serial = fresh_scripted_stack();
    stack::install_test_stack(StackCore::new_loopback(LoopbackDev::new()));
    // the venue's loopback address (netaddr.rc's `add 127.0.0.1 255.0.0.0')
    {
        let mut g = stack::enter_stack();
        let core = g.core.as_mut().expect("pin (wr04): core installed");
        core.iface.update_ip_addrs(|addrs| {
            addrs.push(IpCidr::Ipv4(Ipv4Cidr::new(Ipv4Address::new(127, 0, 0, 1), 8)))
                .expect("pin (wr04): addr fits");
        });
    }

    let (sid, _gsrv) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, sid, b"announce 5357").expect("pin (wr04): announce");
    let (cid, _gcli) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, cid, b"connect 127.0.0.1!5357").expect("pin (wr04): connect");
    let nc = crate::devip::open(&tcp_listen_chan(sid), crate::dat::OREAD).expect("pin (wr04): listen pops");
    let nid = ((nc.qid.path >> 5) & 0xfff) as usize;
    assert_eq!(
        tcp_sock_state(nid),
        Some(tcp::State::Established),
        "pin (wr04): the accepted conv is Established"
    );

    // Exceed POOL_SOCK_BUF so the client needs an ACK from the accepted
    // pool member before the write can complete.
    let _gnid = ConvGuard(Proto::Tcp, nid); // closed even on the park-bound panic below
    let payload = [0x5au8; stack::POOL_SOCK_BUF + 952]; // 3000 bytes: 2048 + the overflow tail

    // A delayed ACK would park the writer in this single-threaded harness.
    set_on_block(|| {
        panic!(
            "pin (wr04): a devip path PARKED mid bulk write — the >2048-byte write into \
             the ANNOUNCED connection did not complete on the writes'/reads' own drives \
             (the stock Nagle + 10 ms delayed-ACK hold on the accept-pool member: the \
             tx-buffer drain waits on a post-deadline drive no parked proc can ever run \
             — the CR-03 mechanism record)"
        );
    });

    // The client's bulk write through the REAL tcp_write_data path — the
    // wire shape exportfs/secstore issue into an announced connection.
    proto::tcp_write_data(cid, &payload).expect("pin (wr04): the bulk write");

    // The accepted connection drains ALL 3000 bytes through the REAL
    // tcp_read_data path — the first read empties the 2048 rx buffer,
    // and the drain of the remaining tail rides the reads' own pre-block
    // drives (the window-update leg), never a timer.
    let mut got = [0u8; stack::POOL_SOCK_BUF + 952];
    let mut filled = 0usize;
    while filled < got.len() {
        let n = proto::tcp_read_data(nid, &mut got[filled..]).expect("pin (wr04): the drain read") as usize;
        assert!(n > 0, "pin (wr04): a mid-drain EOF — the bulk write truncated");
        filled += n;
    }
    assert_eq!(got, payload, "pin (wr04): every byte arrived, in order, uncorrupted");
}

// ---------------------------------------------------------------------------
// A parked waiter must wake through `tick_check` alone, without another
// file operation driving retransmit, keepalive or connect deadlines.
// ---------------------------------------------------------------------------

#[test]
fn parked_socket_waiter_wakes_at_the_poll_at_deadline_via_tick_check() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();

    // The connect parks inside tcp_connect_wait with the SYN's
    // retransmit deadline armed from poll_at (the 1000 ms RTO floor —
    // pin (c)'s fact).  From INSIDE the park: advance the clock past the
    // deadline and run the timer sweep — NEVER drive_stack — then assert
    // the waiter transitioned to WOKEN on the timer leg alone.
    set_on_block(move || {
        assert_eq!(
            stack::net_deadline(),
            Some(1000),
            "pin (park-timer): the retransmit deadline is armed from poll_at at the park"
        );
        set_ticks(120_001); // past the connect deadline too — the woken loop terminates
        stack::tick_check(120_001); // the timer sweep: the ONLY wake source
        assert_eq!(
            take_wake_log(),
            std::vec![STUB_PID],
            "pin (park-timer): tick_check alone WOKE the parked socket waiter — no syscall-context poll anywhere"
        );
    });

    // The woken context drives the stack and reports the connect timeout.
    let err = proto::ctl_write(Proto::Tcp, id, b"connect 10.0.0.2!1234")
        .err()
        .expect("pin (park-timer): the connect ends");
    assert_eq!(err, "connection timed out", "pin (park-timer): the woken waiter drives to its deadline verdict");
    assert!(block_count() > 0, "pin (park-timer): the connect PARKED — the wake above woke a real park");
}

// ---------------------------------------------------------------------------
// `checksum` and `tcpporthogdefense` are accepted and recorded with a
// netlog note (no smoltcp mechanism; contract §5.1), keepalive requires
// Established, and the tcp ctl fallthrough errors the contract's strings.
// ---------------------------------------------------------------------------

#[test]
fn tcp_checksum_and_porthog_are_accepted_and_recorded() {
    let _serial = fresh_scripted_stack();
    let (id, _g) = alloc_tcp_conv();

    // The netlog flag gates the note: set → the notes land in the queue.
    crate::devip::netlog::ctl(b"set tcp").expect("pin (oq4): set tcp");
    proto::ctl_write(Proto::Tcp, id, b"checksum 0").expect("pin (oq4): checksum accepted");
    proto::ctl_write(Proto::Tcp, id, b"tcpporthogdefense on").expect("pin (oq4): porthog on accepted");
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        assert!(t.table(Proto::Tcp)[id].nochecksum, "pin (oq4): checksum 0 recorded on the conv");
    }
    let lines = crate::devip::netlog::drain_lines();
    assert_eq!(lines.len(), 2, "pin (oq4): both verbs noted under the tcp flag");
    assert!(lines[0].windows(8).any(|w| w == b"checksum"), "pin (oq4): the checksum note");
    assert!(lines[1].windows(17).any(|w| w == b"tcpporthogdefense"), "pin (oq4): the porthog note");

    // Flag cleared → the verbs stay accepted-and-recorded but no note emits.
    crate::devip::netlog::ctl(b"clear tcp").expect("pin (oq4): clear tcp");
    proto::ctl_write(Proto::Tcp, id, b"checksum 1").expect("pin (oq4): checksum 1 accepted");
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        assert!(!t.table(Proto::Tcp)[id].nochecksum, "pin (oq4): checksum 1 recorded");
    }
    assert!(crate::devip::netlog::drain_lines().is_empty(), "pin (oq4): gated when clear");

    // keepalive requires the Established state — the donor's typo verbatim.
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"keepalive").err().expect("pin (oq4): the error"),
        "connection must be in Establised state",
        "pin (oq4): the keepalive state gate"
    );
    // The ctl fallthrough strings (contract §5.1/§11).
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"tcpporthogdefense maybe").err().expect("pin (oq4): the error"),
        "unknown value for tcpporthogdefense"
    );
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"frobnicate").err().expect("pin (oq4): the error"),
        "unknown control request"
    );
}

// ---------------------------------------------------------------------------
// Observability and control: iproute
// longest-match + verbs + smoltcp mirror, the ndb offset/OTRUNC/Eio/vers
// semantics, the netlog set→emit→blocked-reader-wakes cycle, and the
// generic ctl verbs' contract error strings on tcp.
// ---------------------------------------------------------------------------

/// A chan for a top-level /net file (the QTOPDIR-child qid shape).
fn top_file_chan(tag: u64) -> crate::dat::Chan {
    let q = crate::devip::qid(0, 0, tag);
    crate::dat::Chan::new(
        crate::dat::DEV_IP,
        crate::dat::Qid { path: q, vers: 0, typ: crate::dat::QTFILE },
        crate::dat::OREAD,
    )
}

/// The generic ctl verbs land on tcp with the contract's error strings
/// (contract §4 — the acceptance is "handled on EVERY proto's ctl"; the
/// pin exercises tcp — icmp/udp/ipifc share the same dispatch by
/// construction).
#[test]
fn tcp_generic_verbs_land_with_contract_errors() {
    let _serial = fresh_scripted_stack();
    let (id, _g) = alloc_tcp_conv();
    // maxfragsize (the source-only verb): bare → the needs-size error;
    // with a value → recorded on the conv.
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"maxfragsize").err().expect("pin (gen): the error"),
        "maxfragsize needs size"
    );
    proto::ctl_write(Proto::Tcp, id, b"maxfragsize 1400").expect("pin (gen): maxfragsize lands");
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        assert_eq!(t.table(Proto::Tcp)[id].maxfragsize, 1400, "pin (gen): maxfragsize recorded");
    }
    // addmulti/remmulti's contract strings.
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"addmulti").err().expect("pin (gen): the error"),
        "addmulti needs interface address"
    );
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"addmulti 127.0.0.1").err().expect("pin (gen): the error"),
        "addmulti for a non multicast address",
        "pin (gen): a non-multicast raddr rejects"
    );
    assert_eq!(
        proto::ctl_write(Proto::Tcp, id, b"remmulti").err().expect("pin (gen): the error"),
        "remmulti needs interface address"
    );
    // ignoreadvice records.
    proto::ctl_write(Proto::Tcp, id, b"ignoreadvice").expect("pin (gen): ignoreadvice");
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        assert!(t.table(Proto::Tcp)[id].ignoreadvice, "pin (gen): ignoreadvice recorded");
    }
}

/// The iproute forest: longest-match lookup, the verb semantics, the
/// contract line format, and the default route's smoltcp mirror.
#[test]
fn iproute_longest_match_verbs_and_smoltcp_mirror() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let route_ctl = |buf: &[u8]| crate::devip::route::ctl(buf);
    // Clean slate (the table is process-global; pins serialize).
    route_ctl(b"flush").expect("pin (route): flush");
    // A /8 and a /16 under it: the /16 wins inside it, the /8 covers the
    // rest, nothing matches outside.
    route_ctl(b"add 10.0.0.0 255.0.0.0 10.0.0.9").expect("pin (route): add /8");
    route_ctl(b"add 10.1.0.0 255.255.0.0 10.0.0.10").expect("pin (route): add /16");
    let r = crate::devip::route::lookup(&mapped(Ipv4Address::new(10, 1, 2, 3))).expect("pin (route): the /16 matches");
    assert_eq!(r.nexthop, mapped(Ipv4Address::new(10, 0, 0, 10)), "pin (route): longest-match picks the /16");
    let r = crate::devip::route::lookup(&mapped(Ipv4Address::new(10, 2, 3, 4))).expect("pin (route): the /8 matches");
    assert_eq!(r.nexthop, mapped(Ipv4Address::new(10, 0, 0, 9)), "pin (route): the /8 covers the rest");
    assert!(
        crate::devip::route::lookup(&mapped(Ipv4Address::new(11, 0, 0, 1))).is_none(),
        "pin (route): no match outside the table"
    );
    // The tag verb binds to subsequent adds.
    route_ctl(b"tag test").expect("pin (route): tag");
    route_ctl(b"add 192.168.0.0 255.255.0.0 10.0.0.11").expect("pin (route): tagged add");
    let r = crate::devip::route::lookup(&mapped(Ipv4Address::new(192, 168, 1, 1))).expect("pin (route): the tagged route");
    assert_eq!(&r.tag, b"test", "pin (route): the tag bound");
    // The read content is the contract's line format ("%-15I %-4M %-15I
    // %4.4s %4.4s %3s\n" — target mask nexthop flags tag ifc).
    let text = std::string::String::from_utf8(crate::devip::route::content()).expect("pin (route): utf8");
    assert!(text.contains("10.0.0.0"), "pin (route): the target column");
    assert!(text.contains("255.0.0.0"), "pin (route): the mask column");
    assert!(text.contains("10.0.0.9"), "pin (route): the nexthop column");
    assert!(text.contains("test"), "pin (route): the tag column");
    // remove: the /16 falls away, the /8 covers.
    route_ctl(b"remove 10.1.0.0 255.255.0.0").expect("pin (route): remove");
    let r = crate::devip::route::lookup(&mapped(Ipv4Address::new(10, 1, 2, 3))).expect("pin (route): falls through");
    assert_eq!(r.nexthop, mapped(Ipv4Address::new(10, 0, 0, 9)), "pin (route): the /8 covers after the remove");
    // The default route mirrors into smoltcp's Routes (and out on remove).
    route_ctl(b"add 0.0.0.0 0.0.0.0 10.0.0.2").expect("pin (route): add default");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (route): stack installed");
        let def = core.iface.routes().get_default_ipv4_route();
        assert!(def.is_some(), "pin (route): the default route mirrored into smoltcp's Routes");
    }
    route_ctl(b"remove 0.0.0.0 0.0.0.0").expect("pin (route): remove default");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (route): stack installed");
        assert!(
            core.iface.routes().get_default_ipv4_route().is_none(),
            "pin (route): the remove mirrored out of smoltcp's Routes"
        );
    }
    // flush empties the table.
    route_ctl(b"flush").expect("pin (route): flush");
    assert!(crate::devip::route::content().is_empty(), "pin (route): flush empties");
    // The verb error strings (contract §2/§11).
    assert_eq!(route_ctl(b"frobnicate").err().expect("pin (route): the error"), "bad arg in system call");
    assert_eq!(route_ctl(b"add 10.0.0.0 255.0.0.0").err().expect("pin (route): the error"), "bad arg in system call");
}

/// `add 0.0.0.0 0.0.0.0 <gw>` may precede bind. Binding must replay
/// the recorded default into the fresh smoltcp core.
#[test]
fn iproute_default_recorded_before_bind_lands_at_bind() {
    // A bare seam: NO core at all (the pre-bind record skips the mirror).
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    crate::devip::route::ctl(b"flush").expect("pin (wr06): flush");

    // Record the default route with NO bound medium.
    crate::devip::route::ctl(b"add 0.0.0.0 0.0.0.0 10.0.0.2").expect("pin (wr06): the pre-bind record");

    // The bind replays it into the fresh core's smoltcp Routes.
    let id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (wr06): ipifc clone");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (wr06): bind loopback");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (wr06): the core");
        assert!(
            core.iface.routes().get_default_ipv4_route().is_some(),
            "pin (wr06): the pre-bind record mirrored into smoltcp at bind"
        );
    }

    // Teardown: flush the record, unbind, close.
    crate::devip::route::ctl(b"flush").expect("pin (wr06): flush");
    ipifc::ctl(id, b"unbind", &[]).expect("pin (wr06): unbind");
    conv::conv_close(conv::Proto::Ipifc, id);
}

/// The ndb semantics (contract §2): append-at-offset, OWRITE|OTRUNC zeroes
/// first, Eio past end (`off > strlen` or `off+n >= 1024`), qid.vers bumps
/// on every write.
#[test]
fn ndb_offset_otrunc_eio_and_vers_bumps() {
    let _serial = fresh_scripted_stack();
    let base = top_file_chan(crate::devip::QNDB);
    // OWRITE|OTRUNC open zeroes the buffer first (the era's single-user
    // collapse dropped the donor's iseve gate).
    let mut c = crate::devip::open(&base, crate::dat::OWRITE | crate::dat::OTRUNC).expect("pin (ndb): open");
    let stat_vers = |c: &crate::dat::Chan| {
        let mut sb = [0u8; 128];
        let n = crate::devip::stat(c, &mut sb).expect("pin (ndb): stat") as usize;
        assert!(n >= 11, "pin (ndb): a full stat record");
        u32::from_le_bytes([sb[7], sb[8], sb[9], sb[10]])
    };
    let v0 = stat_vers(&c);
    crate::devip::write(&mut c, b"hello", 0).expect("pin (ndb): write at 0");
    let v1 = stat_vers(&c);
    assert!(v1 > v0, "pin (ndb): vers bumped on the write");
    let mut buf = [0u8; 16];
    let n = crate::devip::read(&mut c, &mut buf, 0).expect("pin (ndb): read back") as usize;
    assert_eq!(&buf[..n], b"hello", "pin (ndb): the content read back");
    // Append at the CURRENT end (off == strlen is legal; off > strlen is Eio).
    crate::devip::write(&mut c, b" world", 5).expect("pin (ndb): append at end");
    let n = crate::devip::read(&mut c, &mut buf, 0).expect("pin (ndb): re-read") as usize;
    assert_eq!(&buf[..n], b"hello world", "pin (ndb): the append landed at the offset");
    assert_eq!(
        crate::devip::write(&mut c, b"x", 12).err().expect("pin (ndb): the error"),
        "i/o error",
        "pin (ndb): off > strlen → Eio"
    );
    // off+n >= 1024 → Eio (the donor's 1024-byte Fs.ndb bound).
    assert_eq!(
        crate::devip::write(&mut c, &[0u8; 8], 1020).err().expect("pin (ndb): the error"),
        "i/o error",
        "pin (ndb): off+n >= 1024 → Eio"
    );
    // A fresh OWRITE|OTRUNC open zeroes again (the content is gone).
    let mut c2 = crate::devip::open(&base, crate::dat::OWRITE | crate::dat::OTRUNC).expect("pin (ndb): reopen otrunc");
    let n = crate::devip::read(&mut c2, &mut buf, 0).expect("pin (ndb): read after otrunc") as usize;
    assert_eq!(n, 0, "pin (ndb): OWRITE|OTRUNC zeroed the buffer");
}

/// The netlog cycle (contract §2): set arms the flag, the
/// gated emit lands the line, and the reader — BLOCKED on the empty queue
/// first — wakes and pops it.
#[test]
fn netlog_set_emit_wakes_blocked_reader() {
    let _serial = fresh_scripted_stack();
    // A clean slate: clear the flags and drain anything queued.
    crate::devip::netlog::ctl(b"clear tcp udp icmp ip").expect("pin (netlog): clear");
    let _ = crate::devip::netlog::drain_lines();
    // The verb error strings (contract §2): bare set/clear/only → Ebadnetctl.
    assert_eq!(
        crate::devip::netlog::ctl(b"set").err().expect("pin (netlog): the error"),
        "too few arguments for netlog control message"
    );
    // Gated: with the flag clear the emit is dropped.
    crate::devip::netlog::emit(crate::devip::netlog::LOG_TCP, b"tcp: dropped note".to_vec());
    assert!(crate::devip::netlog::drain_lines().is_empty(), "pin (netlog): gated when clear");
    // Set the flag; the reader parks on the empty queue; the emit lands
    // from INSIDE the park (the on-block seam — the park is recorded).
    crate::devip::netlog::ctl(b"set tcp").expect("pin (netlog): set tcp");
    let before = block_count();
    set_on_block(|| {
        crate::devip::netlog::emit(crate::devip::netlog::LOG_TCP, b"tcp: test note".to_vec());
    });
    let mut buf = [0u8; 128];
    let n = crate::devip::netlog::read(&mut buf).expect("pin (netlog): the read returns");
    assert_eq!(&buf[..n as usize], b"tcp: test note", "pin (netlog): the line landed verbatim");
    assert!(block_count() > before, "pin (netlog): the read BLOCKED before the emit landed");
    assert!(
        take_wake_log().contains(&STUB_PID),
        "pin (netlog): the emit woke the blocked reader (the wake-after-drop drain)"
    );
    // only <addr> records the restriction (the ether era's per-packet gate).
    crate::devip::netlog::ctl(b"only 10.0.0.1").expect("pin (netlog): only");
}

// ---------------------------------------------------------------------------
// Ethernet tests: the EtherDev arrival-order merge across
// the three netif conv queues (0x800/0x806/0x86dd), the /net/arp snoop
// feeding OK/WAIT entries BOTH directions, the gratuitous-ARP emission on
// add, and the address-class demux (contract §12.4).  The scripted ether
// device (ScriptedEtherDev) is Medium::Ethernet: whole 14-byte-header
// frames; TX frames are captured; the snoop feed is live through the
// real receive()/transmit() call sites.
// ---------------------------------------------------------------------------

/// The scripted ether MACs (guest + gateway).
const GUEST_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const GW_MAC: [u8; 6] = [0x52, 0x55, 0x0a, 0x00, 0x02, 0x02];
/// The scripted guest/gateway v4 addresses (the slirp shape).
const GW4: Ipv4Address = Ipv4Address::new(10, 0, 2, 2);
const GUEST4: Ipv4Address = Ipv4Address::new(10, 0, 2, 15);

/// Craft a WHOLE ARP frame (14-byte ethernet header + the 28-byte ARP
/// payload) with smoltcp's wire codecs.
fn arp_eth_frame(
    op: smoltcp::wire::ArpOperation,
    sha: [u8; 6],
    spa: Ipv4Address,
    tpa: Ipv4Address,
) -> Vec<u8> {
    use smoltcp::wire::{
        ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr,
    };
    let repr = ArpRepr::EthernetIpv4 {
        operation: op,
        source_hardware_addr: EthernetAddress(sha),
        source_protocol_addr: spa,
        target_hardware_addr: EthernetAddress([0; 6]),
        target_protocol_addr: tpa,
    };
    let mut frame = alloc_vec(14 + 28);
    let mut ef = EthernetFrame::new_unchecked(&mut frame[..]);
    EthernetRepr {
        src_addr: EthernetAddress(sha),
        dst_addr: EthernetAddress([0xff; 6]),
        ethertype: EthernetProtocol::Arp,
    }
    .emit(&mut ef);
    let mut pkt = ArpPacket::new_unchecked(ef.payload_mut());
    repr.emit(&mut pkt);
    frame
}

/// Craft a minimal whole-frame IPv4 packet (the 0x800 lane) — `tag` is
/// the frame's distinguishing last byte (the merge pin's identity).
fn ipv4_eth_frame(tag: u8) -> Vec<u8> {
    let mut bytes = alloc_vec(14 + 20);
    {
        let mut ef = smoltcp::wire::EthernetFrame::new_unchecked(&mut bytes[..]);
        smoltcp::wire::EthernetRepr {
            src_addr: smoltcp::wire::EthernetAddress(GUEST_MAC),
            dst_addr: smoltcp::wire::EthernetAddress(GW_MAC),
            ethertype: smoltcp::wire::EthernetProtocol::Ipv4,
        }
        .emit(&mut ef);
    }
    {
        let mut ip = Ipv4Packet::new_unchecked(&mut bytes[14..]);
        Ipv4Repr {
            src_addr: GUEST4,
            dst_addr: GW4,
            next_header: IpProtocol::Tcp,
            payload_len: 0,
            hop_limit: 64,
        }
        .emit(&mut ip, &ChecksumCapabilities::default());
    }
    bytes[14 + 19] = tag; // the IP header's last byte carries the tag
    bytes
}

/// Craft a minimal whole-frame IPv6 packet (the 0x86dd lane; next_header
/// TCP — NOT ICMPv6, so the NDP snoop skips it).
fn ipv6_eth_frame(tag: u8) -> Vec<u8> {
    let mut bytes = alloc_vec(14 + 40);
    {
        let mut ef = smoltcp::wire::EthernetFrame::new_unchecked(&mut bytes[..]);
        smoltcp::wire::EthernetRepr {
            src_addr: smoltcp::wire::EthernetAddress(GUEST_MAC),
            dst_addr: smoltcp::wire::EthernetAddress(GW_MAC),
            ethertype: smoltcp::wire::EthernetProtocol::Ipv6,
        }
        .emit(&mut ef);
    }
    // Version 6 (the top nibble of byte 0) + the tag in the last byte.
    bytes[14] = 0x60 | (tag >> 4);
    bytes[14 + 39] = tag;
    bytes
}

/// Pin 1: the EtherDev RX merge pops the three conv queues in ARRIVAL
/// order (the global ingress seq stamps), not lane order.
#[test]
fn etherdev_merges_the_three_conv_queues_in_arrival_order() {
    use smoltcp::phy::{Device, RxToken};
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    let mut dev = crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC);
    // Out-of-order arrival across the three lanes: seq 3 on the IPv4
    // lane, seq 1 on the IPv6 lane, seq 2 on the ARP lane.  (The ARP
    // lane's frame carries a zeroed payload — unparseable as ARP, so the
    // snoop skips it and the merge pin stays isolated from the table.)
    let f_v6 = ipv6_eth_frame(1);
    let f_arp = {
        let mut f = alloc_vec(14 + 28);
        f[12] = 0x08;
        f[13] = 0x06;
        f
    };
    let f_v4 = ipv4_eth_frame(3);
    dev.push_rx(3, f_v4.clone());
    dev.push_rx(1, f_v6.clone());
    dev.push_rx(2, f_arp.clone());
    for expected in [&f_v6, &f_arp, &f_v4] {
        let (rx, _tx) = dev.receive(smoltcp::time::Instant::ZERO).expect("pin (merge): a frame");
        rx.consume(|got| {
            assert_eq!(got, expected.as_slice(), "pin (merge): arrival order, not lane order");
        });
    }
    assert!(
        dev.receive(smoltcp::time::Instant::ZERO).is_none(),
        "pin (merge): the queues drained"
    );
}

/// Pin 2: the /net/arp snoop feeds OK/WAIT entries on scripted frames in
/// BOTH directions — an RX reply records (ip→mac, OK); a TX solicitation
/// records (tpa, WAIT); the TX gratuitous announcement records OK; the
/// WAIT completes to OK when the RX reply arrives.  Plus the file
/// surface's 90-byte line + the offset%90 gate.
#[test]
fn arp_snoop_feeds_ok_and_wait_entries_both_directions() {
    use smoltcp::phy::{Device, RxToken, TxToken};
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    let mut dev = crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC);

    // RX: the gateway's ARP reply (gw is GW_MAC) — an OK entry.
    let reply = arp_eth_frame(smoltcp::wire::ArpOperation::Reply, GW_MAC, GW4, GUEST4);
    {
        dev.push_rx(1, reply);
        let (rx, _tx) = dev.receive(smoltcp::time::Instant::ZERO).expect("pin (arp): the reply");
        rx.consume(|_| {});
    }
    let gw16 = crate::devip::v4prefix_of(&GW4.octets());
    assert_eq!(
        crate::devip::arp::test_lookup(&gw16),
        Some((GW_MAC, true)),
        "pin (arp): the RX reply fed (gw→mac, OK)"
    );

    // TX: our own solicitation (who-has 10.0.2.3 tell guest) — a WAIT
    // entry keyed by the TARGET.
    let server = Ipv4Address::new(10, 0, 2, 3);
    let solicit = arp_eth_frame(smoltcp::wire::ArpOperation::Request, GUEST_MAC, GUEST4, server);
    {
        let tx = dev.transmit(smoltcp::time::Instant::ZERO).expect("pin (arp): a tx token");
        tx.consume(solicit.len(), |buf| buf.copy_from_slice(&solicit));
    }
    let srv16 = crate::devip::v4prefix_of(&server.octets());
    assert_eq!(
        crate::devip::arp::test_lookup(&srv16),
        Some(([0; 6], false)),
        "pin (arp): the TX solicitation fed (target, WAIT)"
    );

    // RX: the server's reply completes the WAIT → OK with its mac.
    let answer = arp_eth_frame(smoltcp::wire::ArpOperation::Reply, GW_MAC, server, GUEST4);
    {
        dev.push_rx(1, answer);
        let (rx, _tx) = dev.receive(smoltcp::time::Instant::ZERO).expect("pin (arp): the reply");
        rx.consume(|_| {});
    }
    assert_eq!(
        crate::devip::arp::test_lookup(&srv16),
        Some((GW_MAC, true)),
        "pin (arp): the reply completed WAIT → OK"
    );

    // The gratuitous TX (spa == tpa) records the announcer as OK (not
    // WAIT — an announcement is not a solicitation).
    let garp = crate::devip::phyadapt::craft_gratuitous_arp(GUEST_MAC, GUEST4.octets());
    {
        let tx = dev.transmit(smoltcp::time::Instant::ZERO).expect("pin (arp): tx for the garp");
        tx.consume(garp.len(), |buf| buf.copy_from_slice(&garp));
    }
    let g16 = crate::devip::v4prefix_of(&GUEST4.octets());
    assert_eq!(
        crate::devip::arp::test_lookup(&g16),
        Some((GUEST_MAC, true)),
        "pin (arp): the gratuitous TX announcement fed (self, OK)"
    );

    // The file surface: the 90-byte line shape with the real "ether"
    // medium field, and the offset%90 gate (arp.c's arpread).
    let mut chan = crate::dat::Chan::new(
        crate::dat::DEV_IP,
        crate::dat::Qid { path: crate::devip::qid(0, 0, crate::devip::QARP), vers: 0, typ: 0 },
        0,
    );
    let mut one = [0u8; 4];
    let n = crate::devip::arp::read(&mut chan, &mut one, 1).expect("pin (arp): the read");
    assert_eq!(n, 0, "pin (arp): offset % 90 != 0 reads 0");
    let mut buf = alloc_vec(90 * 4);
    let n = crate::devip::arp::read(&mut chan, &mut buf, 0).expect("pin (arp): the aligned read")
        as usize;
    assert_eq!(n % 90, 0, "pin (arp): whole lines only");
    assert!(n >= 3 * 90, "pin (arp): the three fed entries print");
    // The gateway's line: "ether  OK       10.0.2.2 ... 52:55:0a:00:02:02".
    let text = std::string::String::from_utf8_lossy(&buf[..n]);
    assert!(text.contains("ether"), "pin (arp): the medium field names ether");
    assert!(text.contains("10.0.2.2"), "pin (arp): the gateway line");
    assert!(text.contains("52:55:0a:00:02:02"), "pin (arp): the gateway mac");
}

/// Pin 3: the gratuitous-ARP emission content (the donor's
/// areg=sendgarp): the crafted frame is a broadcast who-has <ip> tell
/// <ip> REQUEST from the guest MAC — and the seam-dispatch emission (the
/// ipifc add arm's exact call shape) lands it in the scripted device's
/// TX capture.
#[test]
fn gratuitous_arp_emission_content_on_add() {
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    crate::devip::stack::install_test_ether(StackCore::new_scripted_ether(
        crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC),
    ));
    // The ipifc add arm's exact call shape (the ether core's device gets
    // the sendgarp).
    {
        let mut g = stack::enter_stack();
        let core = g.core_mut(stack::CoreSel::Ether(0)).expect("pin (garp): the ether core");
        core.dev.send_gratuitous_arp(GUEST4.octets());
    }
    let frame = {
        let g = stack::enter_stack();
        let core = g.core_ref(stack::CoreSel::Ether(0)).expect("pin (garp): the ether core");
        let crate::devip::phyadapt::StackDev::ScriptedEther(dev) = &core.dev else {
            panic!("pin (garp): not the scripted ether device");
        };
        assert_eq!(dev.tx_log.len(), 1, "pin (garp): exactly one frame emitted");
        dev.tx_log[0].clone()
    };
    // Parse it with the wire codecs: broadcast, ethertype ARP, op
    // Request, sha = the guest MAC, spa == tpa == the guest address.
    let ef = smoltcp::wire::EthernetFrame::new_checked(&frame[..]).expect("pin (garp): eth parse");
    assert!(ef.dst_addr().is_broadcast(), "pin (garp): broadcast");
    assert_eq!(ef.src_addr().0, GUEST_MAC, "pin (garp): src is the guest MAC");
    assert_eq!(ef.ethertype(), smoltcp::wire::EthernetProtocol::Arp, "pin (garp): the 0x806 ethertype");
    let pkt = smoltcp::wire::ArpPacket::new_checked(ef.payload()).expect("pin (garp): arp parse");
    let repr = smoltcp::wire::ArpRepr::parse(&pkt).expect("pin (garp): the repr");
    let (operation, source_hardware_addr, source_protocol_addr, target_protocol_addr) = match repr {
        smoltcp::wire::ArpRepr::EthernetIpv4 {
            operation,
            source_hardware_addr,
            source_protocol_addr,
            target_protocol_addr,
            ..
        } => (operation, source_hardware_addr, source_protocol_addr, target_protocol_addr),
        _ => panic!("pin (garp): not EthernetIpv4"),
    };
    assert_eq!(operation, smoltcp::wire::ArpOperation::Request, "pin (garp): a who-has REQUEST");
    assert_eq!(source_hardware_addr.0, GUEST_MAC, "pin (garp): sha is the guest");
    assert_eq!(source_protocol_addr, GUEST4, "pin (garp): spa is the guest");
    assert_eq!(target_protocol_addr, GUEST4, "pin (garp): tpa == spa (tell-yourself)");
}

/// Pin 4: the address-class demux (contract §12.4): 127/8 and ::1 → the
/// loopback core; everything else → the ether core WHEN BOUND, else the
/// loopback core.
#[test]
fn address_class_demux_loopback_vs_ether() {
    let _serial = fresh_scripted_stack();
    let lo = crate::devip::v4prefix_of(&[127, 1, 2, 3]);
    let other = crate::devip::v4prefix_of(&[10, 0, 2, 15]);
    let v6lo = {
        let mut a = [0u8; 16];
        a[15] = 1;
        a
    };
    let v6other = {
        let mut a = [0u8; 16];
        a[0] = 0x20;
        a[15] = 1;
        a
    };
    {
        // Loopback only: everything demuxes to the
        // loopback core (the fallback — no ether bound).
        let g = stack::enter_stack();
        assert_eq!(g.demux(&lo), stack::CoreSel::Loopback, "pin (demux): 127/8 → loopback");
        assert_eq!(g.demux(&v6lo), stack::CoreSel::Loopback, "pin (demux): ::1 → loopback");
        assert_eq!(g.demux(&other), stack::CoreSel::Loopback, "pin (demux): fallback when no ether");
    }
    // Bind the ether core: the demux table's other arm goes live.
    crate::devip::stack::install_test_ether(StackCore::new_scripted_ether(
        crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC),
    ));
    {
        let g = stack::enter_stack();
        assert_eq!(g.demux(&lo), stack::CoreSel::Loopback, "pin (demux): 127/8 → loopback (ether bound)");
        assert_eq!(g.demux(&v6lo), stack::CoreSel::Loopback, "pin (demux): ::1 → loopback (ether bound)");
        assert_eq!(g.demux(&other), stack::CoreSel::Ether(0), "pin (demux): other v4 → ether");
        assert_eq!(g.demux(&v6other), stack::CoreSel::Ether(0), "pin (demux): other v6 → ether");
        // The wildcard (announce's noaddr) rides the ether core when bound.
        assert_eq!(g.demux(&[0; 16]), stack::CoreSel::Ether(0), "pin (demux): wildcard → ether when bound");
    }
}

/// ipifc add/remove at the
/// boundary values follows the contract doc's behavior with the exact
/// error strings — the 0.0.0.0/0 unnumbered DHCP preconfig ABSORBS (never
/// a smoltcp panic, P-F), a duplicate add is a no-op, an invalid mask
/// errors "bad ip address syntax", remove of a missing lifc errors
/// "devip: no such local address", and a real remove succeeds.
#[test]
fn ipifc_add_remove_boundary_values_follow_the_contract() {
    // A bare seam: NO pre-installed core — the bind below installs the
    // loopback core itself (fresh_scripted_stack's install would trip the
    // bind's already-bound guard).
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    let id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (bound): ipifc clone");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (bound): bind loopback");
    // The absorption (contract §12.6 / P-F): the unspecified add records
    // the DHCP-in-progress marker and NEVER reaches smoltcp's
    // update_ip_addrs (which would panic) — the write succeeds.  The
    // donor's addselfcache null-address side effect fires: ipforme's
    // accept-all flag sets (the DHCP era's accept-all state).
    ipifc::ctl(id, b"add", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (bound): the absorbed add");
    assert!(
        crate::devip::selftab_acceptall(),
        "pin (bound): the absorbed 0.0.0.0 set the accept-all flag (addselfcache's side effect)"
    );
    // A real address, then its DUPLICATE (the donor's already-a-local
    // no-op, ipifc.c:423-437).
    ipifc::ctl(id, b"add", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (bound): the real add");
    ipifc::ctl(id, b"add", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (bound): the duplicate no-op");
    // The invalid mask errors with the exact string.
    let e = ipifc::ctl(id, b"add", &[b"127.0.0.2", b"999.0.0.0"]).expect_err("pin (bound): invalid mask errors");
    assert_eq!(e, "bad ip address syntax", "pin (bound): the invalid-mask string");
    // remove of a missing lifc errors; a real remove succeeds.
    let e = ipifc::ctl(id, b"remove", &[b"10.9.9.9", b"255.255.255.255"])
        .expect_err("pin (bound): remove of a missing lifc errors");
    assert_eq!(e, "devip: no such local address", "pin (bound): the not-found string");
    ipifc::ctl(id, b"remove", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (bound): the real remove");
    // Clean teardown (the FS/static seam state survives across pins):
    // drop the absorbed marker (accept-all clears) + unbind + close.
    ipifc::ctl(id, b"remove", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (bound): drop the marker");
    assert!(!crate::devip::selftab_acceptall(), "pin (bound): the marker's remove clears accept-all");
    ipifc::ctl(id, b"unbind", &[]).expect("pin (bound): unbind");
    conv::conv_close(conv::Proto::Ipifc, id);
}

/// IPv4 absorption: `add 224.0.0.1` (v4
/// multicast) and `add 255.255.255.255` (the limited broadcast) must
/// absorb record-only — smoltcp's check_ip_addrs PANICS on any address
/// that is neither unicast nor unspecified (224/4 fails the unicast arm;
/// the all-ones address is is_broadcast), so pushing either turns an
/// unprivileged ctl write into a kernel panic.  The lifc records (and
/// removes) cleanly; the iface's address list never moves.
#[test]
fn ipifc_add_v4_multicast_and_broadcast_absorb_without_panic() {
    // A bare seam (the bind installs the core itself) — the boundary
    // pin's shape.
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    let id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (mcast4): ipifc clone");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (mcast4): bind loopback");

    ipifc::ctl(id, b"add", &[b"224.0.0.1", b"255.0.0.0"]).expect("pin (mcast4): the v4-multicast add absorbs");
    ipifc::ctl(id, b"add", &[b"255.255.255.255", b"255.255.255.255"])
        .expect("pin (mcast4): the limited-broadcast add absorbs");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (mcast4): the loopback core");
        assert!(
            core.iface.ip_addrs().is_empty(),
            "pin (mcast4): neither absorption reaches smoltcp (P-F)"
        );
    }
    // The records are real lifcs (removable — recorded, not dropped).
    ipifc::ctl(id, b"remove", &[b"224.0.0.1", b"255.0.0.0"]).expect("pin (mcast4): the mcast record removes");
    ipifc::ctl(id, b"remove", &[b"255.255.255.255", b"255.255.255.255"])
        .expect("pin (mcast4): the broadcast record removes");

    ipifc::ctl(id, b"unbind", &[]).expect("pin (mcast4): unbind");
    conv::conv_close(conv::Proto::Ipifc, id);
}

/// Unbind orphan sweep: conversations hold sockets and pools in the stack
/// core independent of the BINDING conv's lifetime.  Dropping the core
/// under them leaves stale SocketHandles; a later re-bind's fresh
/// SocketSet reuses indices from zero, turning the orphaned conv's next
/// op into a smoltcp panic or a silent alias of another conversation's
/// socket.  The sweep orphans every conv whose sel names the dying core
/// BEFORE the drop: references cleared, hangup set, waiters woken.
#[test]
fn ipifc_unbind_orphans_convs_on_the_dying_core() {
    // A bare seam; bind loopback, then swap in the scripted capture
    // device (the v6rt pin's shape — the scripted peer answers the tcp
    // handshake).
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    let ifc = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (orphan): ipifc clone");
    ipifc::ctl(ifc, b"bind", &[b"loopback"]).expect("pin (orphan): bind loopback");
    {
        let mut g = stack::enter_stack();
        g.core = Some(StackCore::new_scripted(ScriptedDev::new()));
    }
    set_guest_addr();

    // A live tcp conv (the scripted peer completes the handshake) and a
    // connected udp conv — both ride the loopback core (no ether bound).
    let (t, _gt) = alloc_tcp_conv();
    scripted_connect(t, 1300);
    assert!(tcp_sock_state(t).is_some(), "pin (orphan): the tcp conv holds a socket");
    let (u, _gu) = alloc_udp_conv();
    proto::ctl_write(Proto::Udp, u, b"connect 10.0.0.2!7000").expect("pin (orphan): udp connect");

    // The unbind (ridden by the BINDING conv, not theirs) orphans both.
    ipifc::ctl(ifc, b"unbind", &[]).expect("pin (orphan): unbind");
    assert_eq!(tcp_sock_state(t), None, "pin (orphan): the tcp conv's socket reference is cleared");
    assert!(tcp_conv_snapshot(t).5, "pin (orphan): the tcp conv carries the hangup");
    let (hu, _) = udp_conv_hangup_err(u);
    assert!(hu.is_some(), "pin (orphan): the udp conv carries the hangup");
    let e = proto::tcp_read_data(t, &mut [0u8; 16]).expect_err("pin (orphan): the orphaned tcp read errors");
    assert_eq!(e, "i/o on hungup channel", "pin (orphan): the hangup error, not a socket touch");
    assert!(proto::udp_write_data(u, b"x").is_err(), "pin (orphan): the orphaned udp write errors");

    // The poison window: a RE-bind installs a fresh core whose SocketSet
    // reuses indices from zero — touching the orphaned conv must error,
    // never panic or alias a successor socket.
    ipifc::ctl(ifc, b"bind", &[b"loopback"]).expect("pin (orphan): re-bind");
    let e = proto::tcp_read_data(t, &mut [0u8; 16]).expect_err("pin (orphan): the post-rebind read errors");
    assert_eq!(e, "i/o on hungup channel", "pin (orphan): no stale-handle touch after re-bind");
    assert!(proto::udp_write_data(u, b"x").is_err(), "pin (orphan): the post-rebind udp write errors");

    // Teardown: drop the second binding (the orphans hold no seam
    // references, so this unbind's sweep is a no-op) and close the ifc.
    ipifc::ctl(ifc, b"unbind", &[]).expect("pin (orphan): teardown unbind");
    conv::conv_close(conv::Proto::Ipifc, ifc);
}

/// Reject a second binding before running the target medium's bind
/// action, even when that medium's own slot is free.
#[test]
fn ipifc_bind_rejects_a_conv_already_bound_to_another_medium() {
    // A bare seam (the bind installs the core itself).
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    let id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (rebind): ipifc clone");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (rebind): bind loopback");

    // The same-medium arm (pre-existing): the target slot is occupied.
    let e = ipifc::ctl(id, b"bind", &[b"loopback"]).expect_err("pin (rebind): same-medium re-bind errors");
    assert_eq!(e, "interface already bound", "pin (rebind): the slot arm");
    // The cross-medium case errors before the ether medium's
    // bind action (which needs the host-absent netif machinery) runs.
    let e = ipifc::ctl(id, b"bind", &[b"ether", b"#l0"])
        .expect_err("pin (rebind): the cross-medium re-bind errors");
    assert_eq!(e, "interface already bound", "pin (rebind): the donor's ifc->medium != nil check");

    // After unbind the conversation may bind again.
    ipifc::ctl(id, b"unbind", &[]).expect("pin (rebind): unbind");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (rebind): bind after unbind");
    ipifc::ctl(id, b"unbind", &[]).expect("pin (rebind): teardown unbind");
    conv::conv_close(conv::Proto::Ipifc, id);
}

/// Fsprotoclone's `p->inuse` (ipifcinuse): an ipifc conv that bound a
/// medium is in use after its last close, so the next clone gets another
/// slot; an unbind frees it for the clone after.
#[test]
fn ipifc_clone_never_reissues_a_bound_conv() {
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    let bound = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (inuse): ipifc clone");
    ipifc::ctl(bound, b"bind", &[b"loopback"]).expect("pin (inuse): bind loopback");
    ipifc::ctl(bound, b"add", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (inuse): add");
    conv::conv_close(conv::Proto::Ipifc, bound);

    let next = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (inuse): second clone");
    assert_ne!(next, bound, "pin (inuse): a bound conv is not handed out again");
    let e = ipifc::ctl(next, b"bind", &[b"loopback"]).expect_err("pin (inuse): the medium stays bound");
    assert_eq!(e, "interface already bound");
    conv::conv_close(conv::Proto::Ipifc, next);

    // Reopening the bound conv's ctl (conv_open's revival) keeps it bound.
    conv::conv_open(conv::Proto::Ipifc, bound, crate::dat::ORDWR).expect("pin (inuse): reopen ctl");
    conv::conv_close(conv::Proto::Ipifc, bound);
    let again = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (inuse): clone after reopen");
    assert_ne!(again, bound, "pin (inuse): a revived conv is still bound");
    conv::conv_close(conv::Proto::Ipifc, again);

    // The unbind ends ipifcinuse: the slot is the first free one again.
    ipifc::ctl(bound, b"remove", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (inuse): remove");
    ipifc::ctl(bound, b"unbind", &[]).expect("pin (inuse): unbind");
    let reused = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (inuse): clone after unbind");
    assert_eq!(reused, bound, "pin (inuse): an unbound, closed conv is free");
    conv::conv_close(conv::Proto::Ipifc, reused);
}

/// Two IPv4 logical interfaces on the same subnet
/// share the net/bcast/defmask/255.255.255.255 self-cache entries (the
/// adds collapse duplicates), so removing ONE address must keep the
/// entries the other logical interface still implies.
#[test]
fn ipifc_remove_keeps_shared_selftab_entries_for_surviving_lifcs() {
    // A bare seam (the bind installs the core itself).
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};
    let id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (share): ipifc clone");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (share): bind loopback");

    // Two lifcs on the SAME subnet (10.0.0/24): the family entries stand
    // once each (the adds collapsed the duplicates).
    ipifc::ctl(id, b"add", &[b"10.0.0.1", b"255.255.255.0"]).expect("pin (share): first add");
    ipifc::ctl(id, b"add", &[b"10.0.0.2", b"255.255.255.0"]).expect("pin (share): second add");
    // The entry forms (the donor's addselfcache arithmetic over the
    // v4-mapped pair, ipifc.c:481-504): the NETWORK entries keep the
    // v4-mapped form ((ip & mask) & mask preserves the 00..00 ff ff
    // prefix); the BROADCAST entries carry 0xff prefix bytes
    // ((ip & mask) | ~mask sets every ~mask bit, incl. the prefix).
    let mut bcast = [0xffu8; 16];
    bcast[12..].copy_from_slice(&[10, 0, 0, 255]);
    let net = crate::devip::v4prefix_of(&[10, 0, 0, 0]);
    let allones = crate::devip::v4prefix_of(&[255, 255, 255, 255]);
    assert!(crate::devip::selftab_contains(&bcast), "pin (share): the subnet broadcast stands");
    assert!(crate::devip::selftab_contains(&net), "pin (share): the network entry stands");

    // Remove one lifc: its own unicast entry goes; the shared family
    // SURVIVES (the second lifc still implies it).
    ipifc::ctl(id, b"remove", &[b"10.0.0.1", b"255.255.255.0"]).expect("pin (share): the first remove");
    assert!(
        !crate::devip::selftab_contains(&mapped(Ipv4Address::new(10, 0, 0, 1))),
        "pin (share): the removed address's unicast entry goes"
    );
    assert!(crate::devip::selftab_contains(&bcast), "pin (share): the subnet broadcast survives");
    assert!(crate::devip::selftab_contains(&net), "pin (share): the network entry survives");
    assert!(crate::devip::selftab_contains(&allones), "pin (share): the all-ones broadcast survives");
    assert!(
        crate::devip::selftab_contains(&mapped(Ipv4Address::new(10, 0, 0, 2))),
        "pin (share): the survivor's unicast entry stands"
    );

    // Removing the survivor strips the family (the last implier went).
    ipifc::ctl(id, b"remove", &[b"10.0.0.2", b"255.255.255.0"]).expect("pin (share): the second remove");
    assert!(!crate::devip::selftab_contains(&bcast), "pin (share): the last implier's remove strips the broadcast");
    assert!(!crate::devip::selftab_contains(&net), "pin (share): the last implier's remove strips the network");

    ipifc::ctl(id, b"unbind", &[]).expect("pin (share): unbind");
    conv::conv_close(conv::Proto::Ipifc, id);
}

// ---------------------------------------------------------------------------
// DHCP preconfiguration and broadcast transmission through devip's file API.
// ---------------------------------------------------------------------------

/// `add 0.0.0.0 0.0.0.0` succeeds and leaves a netlog note without
/// passing a non-unicast address to smoltcp's `update_ip_addrs`.
#[test]
fn ipifc_dhcp_preconfig_absorbs_with_zero_iface_addresses_and_a_netlog_note() {
    // A bare seam (the bind installs the core itself) — the boundary
    // pin's shape.
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc, netlog};
    // The note is flag-gated (netlog's emit drops when the flag is off):
    // enable `ip` first; drain any stale lines so the assertion reads
    // only THIS pin's output.
    netlog::ctl(b"set ip").expect("pin (absorb): set ip");
    let _ = netlog::drain_lines();

    let id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (absorb): ipifc clone");
    ipifc::ctl(id, b"bind", &[b"loopback"]).expect("pin (absorb): bind loopback");
    ipifc::ctl(id, b"add", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (absorb): the absorbed add");

    // Zero configured addresses on the iface (the marker never reached
    // smoltcp).
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (absorb): the loopback core");
        assert!(
            core.iface.ip_addrs().is_empty(),
            "pin (absorb): the absorbed add leaves zero smoltcp addresses (P-F)"
        );
    }
    assert!(
        crate::devip::selftab_acceptall(),
        "pin (absorb): the addselfcache null-address side effect (accept-all) set"
    );
    let lines = netlog::drain_lines();
    assert!(
        lines.iter().any(|l| l.windows(b"absorbed".len()).any(|w| w == b"absorbed")),
        "pin (absorb): the netlog note records the absorption (D-07); got {lines:?}"
    );

    // Teardown: drop the marker + unbind + close; clear the ip flag.
    ipifc::ctl(id, b"remove", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (absorb): drop the marker");
    ipifc::ctl(id, b"unbind", &[]).expect("pin (absorb): unbind");
    conv::conv_close(conv::Proto::Ipifc, id);
    netlog::ctl(b"clear ip").expect("pin (absorb): clear ip");
}

/// A Bootp-sized
/// datagram written to a port-68 headers-mode conv in the absorbed
/// DHCP-in-progress state leaves the adapter with **src 0.0.0.0** +
/// **dst 255.255.255.255:67** (udp 68 → 67, payload intact). Exercise
/// the ipconfig sequence (`announce *!68` → `headers` →
/// the full-size Bootp write, main.c:1082-1170).  The Offer's return
/// leg (broadcast dst to port 68, still no configured address) reads
/// back the 52-byte Udphdr prefix + the payload.
#[test]
fn dhcp_broadcast_tx_shape_through_the_devip_file_surface() {
    // Bare seam; the loopback bind installs the core, then the scripted
    // device REPLACES it (the pin asserts the IP-level wire shape — the
    // medium (loopback-vs-ether) never alters src/dst at that layer; the
    // ether adapter's construction needs the live netif machinery the
    // host lacks).
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc, proto};

    let ifc_id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (dora): ipifc clone");
    ipifc::ctl(ifc_id, b"bind", &[b"loopback"]).expect("pin (dora): bind loopback");
    {
        let mut g = stack::enter_stack();
        g.core = Some(StackCore::new_scripted(ScriptedDev::new()));
    }
    // The DHCP preconfig (main.c:926's `add %I %I` of IPnoaddr):
    // absorbed devip-side, accept-all set.
    ipifc::ctl(ifc_id, b"add", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (dora): the absorbed add");
    assert!(crate::devip::selftab_acceptall(), "pin (dora): the DHCP-in-progress marker");

    // The udp conv exactly as ipconfig's openlisten builds it
    // (main.c:1381-1411): announce udp!*!68 (libc writes `announce
    // *!68`), then `headers`.
    let (id, _guard) = alloc_udp_conv();
    proto::ctl_write(conv::Proto::Udp, id, b"announce *!68").expect("pin (dora): announce *!68");
    proto::ctl_write(conv::Proto::Udp, id, b"headers").expect("pin (dora): headers");
    let (_, hdrs, laddr, lport, _, _, _, _, _) = udp_conv_snapshot(id);
    assert_eq!(lport, 68, "pin (dora): announced port 68");
    assert_eq!(hdrs, 7, "pin (dora): headers=7 recorded");
    assert_eq!(laddr, [0; 16], "pin (dora): the wildcard announce's laddr is unspecified");

    // The Bootp-shaped headers-mode write: the 52-byte Udphdr prefix
    // (raddr = broadcast, laddr = zeros — dhcpsend's memset shape) + the
    // Bootp fixed part + magic cookie + the marker tail.
    let mut wbuf = alloc_vec(52);
    wbuf[0..16].copy_from_slice(&mapped(Ipv4Address::BROADCAST)); // raddr
    // laddr[16..32] stays zeros (the memset 0 of dhcpsend's Bootp.udphdr)
    wbuf[48..50].copy_from_slice(&67u16.to_be_bytes()); // rport
    wbuf[50..52].copy_from_slice(&68u16.to_be_bytes()); // lport
    let payload = bootp_shaped_payload(DHCP_MARKER);
    let n_payload = payload.len();
    wbuf.extend_from_slice(&payload);
    let n = proto::udp_write_data(id, &wbuf).expect("pin (dora): the write succeeds");
    assert_eq!(n as usize, wbuf.len(), "pin (dora): the write count");

    // The adapter's capture: exactly one frame, src 0.0.0.0 ON THE WIRE,
    // dst 255.255.255.255, udp 68 → 67, payload intact.
    assert_eq!(tx_count(), 1, "pin (dora): the Discover left the adapter (never the silent drop)");
    let (src, dst, sport, dport, got) = {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (dora): the core");
        parse_udp4(&core.dev_scripted().tx_log[0])
    };
    assert_eq!(src, Ipv4Address::UNSPECIFIED, "pin (dora): OQ-1's src 0.0.0.0 through the file surface");
    assert_eq!(dst, Ipv4Address::BROADCAST, "pin (dora): broadcast dst");
    assert_eq!((sport, dport), (68, 67), "pin (dora): the bootp ports");
    assert_eq!(got.len(), n_payload, "pin (dora): the full Bootp payload");
    assert!(got.ends_with(DHCP_MARKER), "pin (dora): payload integrity");

    // The Offer's return leg: broadcast dst to port 68 with STILL no
    // configured address — accepted (udp accepts(): port match +
    // broadcast dst); the headers-mode read synthesizes the 52-byte
    // Udphdr prefix (raddr = the server, rport 67, lport 68).
    let offer_payload = bootp_shaped_payload(OFFER_MARKER);
    push_rx(udp4_frame(DHCP_SERVER, Ipv4Address::BROADCAST, 67, 68, &offer_payload));
    let mut rbuf = alloc_vec(4096);
    let n = proto::udp_read_data(id, &mut rbuf).expect("pin (dora): the Offer reads") as usize;
    assert_eq!(n, 52 + offer_payload.len(), "pin (dora): the prefixed datagram");
    assert_eq!(&rbuf[0..16], &mapped(DHCP_SERVER), "pin (dora): raddr = the server");
    assert_eq!(&rbuf[48..50], &67u16.to_be_bytes(), "pin (dora): rport big-endian");
    assert_eq!(&rbuf[50..52], &68u16.to_be_bytes(), "pin (dora): lport big-endian");
    assert!(rbuf[52..n].ends_with(OFFER_MARKER), "pin (dora): the Offer payload verbatim");

    // Teardown: the lease's post-DORA `remove %I %I` (main.c:963) clears
    // the marker; the convs close.
    ipifc::ctl(ifc_id, b"remove", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (dora): drop the marker");
    assert!(!crate::devip::selftab_acceptall(), "pin (dora): accept-all clears post-lease");
    ipifc::ctl(ifc_id, b"unbind", &[]).expect("pin (dora): unbind");
    conv::conv_close(conv::Proto::Ipifc, ifc_id);
}

// ---------------------------------------------------------------------------
// IPv6: the icmpv6 full-packet bridge
// (P-E), the 40-byte ICMP_USEAD6 headers prefix (write-side), and the
// ipifc v6 verbs (add6/ra6/try + the tentative DAD lifecycle).
// ---------------------------------------------------------------------------

/// The scripted v6 guest/gateway addresses (the Medium::Ip scripted core).
const GUEST6: smoltcp::wire::Ipv6Address =
    smoltcp::wire::Ipv6Address::new(0xfec0, 0, 0, 0, 0, 0, 0, 0x15);
const GW6: smoltcp::wire::Ipv6Address =
    smoltcp::wire::Ipv6Address::new(0xfec0, 0, 0, 0, 0, 0, 0, 0x2);

/// Craft a bare-IPv6 ICMPv6 echo frame (Medium::Ip — no ethernet header)
/// with smoltcp's wire codecs (the checksum computed for real).
fn icmpv6_echo_frame(
    src: smoltcp::wire::Ipv6Address,
    dst: smoltcp::wire::Ipv6Address,
    request: bool,
    ident: u16,
    seq: u16,
    payload: &[u8],
) -> Vec<u8> {
    use smoltcp::wire::{Icmpv6Packet, Icmpv6Repr, Ipv6Packet, Ipv6Repr};
    let repr = if request {
        Icmpv6Repr::EchoRequest { ident, seq_no: seq, data: payload }
    } else {
        Icmpv6Repr::EchoReply { ident, seq_no: seq, data: payload }
    };
    let mut bytes = alloc_vec(40 + repr.buffer_len());
    {
        let mut ip = Ipv6Packet::new_unchecked(&mut bytes);
        Ipv6Repr {
            src_addr: src,
            dst_addr: dst,
            next_header: IpProtocol::Icmpv6,
            payload_len: repr.buffer_len(),
            hop_limit: 255,
        }
        .emit(&mut ip);
    }
    {
        let mut pkt = Icmpv6Packet::new_unchecked(&mut bytes[40..]);
        repr.emit(&src, &dst, &mut pkt, &ChecksumCapabilities::default());
    }
    bytes
}

/// Parse a captured bare-IPv6 ICMPv6 frame: (src, dst, type, ident, seq,
/// the message payload after the 8-byte echo header).  Panics loudly on
/// a non-icmpv6 frame (a pin's parse failure IS the failure).
fn parse_icmpv6(frame: &[u8]) -> (smoltcp::wire::Ipv6Address, smoltcp::wire::Ipv6Address, u8, u16, u16, Vec<u8>) {
    let ip = smoltcp::wire::Ipv6Packet::new_checked(frame).expect("pin: ip6 parse");
    let icmp = smoltcp::wire::Icmpv6Packet::new_checked(ip.payload()).expect("pin: icmpv6 parse");
    let msg = ip.payload();
    (
        ip.src_addr(),
        ip.dst_addr(),
        icmp.msg_type().into(),
        u16::from_be_bytes([msg[4], msg[5]]),
        u16::from_be_bytes([msg[6], msg[7]]),
        msg[8..].to_vec(),
    )
}

/// Read one icmpv6 conv's (state, headers, laddr, lport, raddr) — the pin
/// inspection surface (udp_conv_snapshot's sibling).
fn icmp6_conv_snapshot(id: usize) -> (crate::devip::conv::ConvState, u8, [u8; 16], u16, [u8; 16]) {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    let c = &t.table(crate::devip::conv::Proto::Icmp6)[id];
    (c.state, c.headers, c.laddr, c.lport, c.raddr)
}

/// The full-packet round-trip pin (P-E): a user-built IPv6 packet through
/// the bridge — the scripted iface sees the PARSED payload (the bare
/// ICMPv6 message to smoltcp's socket, the ident overwritten with the
/// conv's lport per icmpkick6); a scripted inbound echo reply surfaces to
/// the data read WITH the synthesized IP6 header (the version/ploadlen/
/// proto/src/dst fields) and the correct ident dispatch.  The conv rides
/// the loopback core over the scripted device (Medium::Ip — bare packets;
/// the ipifc model carries the guest's v6 address so find_local_ip
/// resolves).
#[test]
fn icmpv6_full_packet_round_trip_through_the_bridge() {
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc, proto};

    // The ifc model + the scripted device: bind loopback, swap the core
    // to the scripted capture device, add the guest's v6 address (the
    // v6 update_ip_addrs arm lands it on the scripted iface).
    let ifc_id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (v6rt): ipifc clone");
    ipifc::ctl(ifc_id, b"bind", &[b"loopback"]).expect("pin (v6rt): bind");
    {
        let mut g = stack::enter_stack();
        g.core = Some(StackCore::new_scripted(ScriptedDev::new()));
    }
    ipifc::ctl(ifc_id, b"add", &[b"fec0::15", b"/64"]).expect("pin (v6rt): the v6 add");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (v6rt): the core");
        assert_eq!(
            core.iface.ip_addrs().len(),
            1,
            "pin (v6rt): the v6 address reached the smoltcp iface"
        );
    }

    // The conv: connect to the gateway (ping -6's dial shape) — laddr
    // resolves via the v6 arm of find_local_ip.
    let id = conv::conv_alloc(conv::Proto::Icmp6).expect("pin (v6rt): icmpv6 clone");
    let _guard = ConvGuard(conv::Proto::Icmp6, id);
    proto::ctl_write(conv::Proto::Icmp6, id, b"connect fec0::2!1").expect("pin (v6rt): connect");
    let (state, _h, laddr, lport, raddr) = icmp6_conv_snapshot(id);
    assert_eq!(state, conv::ConvState::Connected, "pin (v6rt): Connected");
    assert_eq!(raddr, GW6.octets(), "pin (v6rt): the recorded raddr");
    assert_eq!(laddr, GUEST6.octets(), "pin (v6rt): laddr resolved via the v6 ifc");
    assert!(lport != 0, "pin (v6rt): the ident port assigned");

    // The write: the user's FULL IPv6 packet (a zeroed 40-byte header
    // area — ping.c's memset shape — + the EchoRequestV6 with a cosmetic
    // user ident the kernel OVERWRITES).
    let mut wbuf = alloc_vec(40);
    wbuf.extend_from_slice(&[128, 0, 0xde, 0xad]); // type 128, code 0, junk cksum
    wbuf.extend_from_slice(&0x1234u16.to_be_bytes()); // user ident (overwritten)
    wbuf.extend_from_slice(&0x0007u16.to_be_bytes()); // seq 7
    wbuf.extend_from_slice(b"pin6-payload");
    let n = proto::icmp6_write_data(id, &wbuf).expect("pin (v6rt): the write");
    assert_eq!(n as usize, wbuf.len(), "pin (v6rt): the write count");
    // The scripted capture: one bare-IPv6 frame, guest → gateway, proto
    // 58, the message's ident = the conv's lport (the kernel overwrite),
    // the payload verbatim, and a VALID checksum (smoltcp recomputed).
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (v6rt): the core");
        assert_eq!(core.dev_scripted().tx_log.len(), 1, "pin (v6rt): one frame out");
        let (src, dst, ty, ident, seq, data) = parse_icmpv6(&core.dev_scripted().tx_log[0]);
        assert_eq!(src, GUEST6, "pin (v6rt): src = the iface's v6 (smoltcp's selection)");
        assert_eq!(dst, GW6, "pin (v6rt): dst = the conv's raddr");
        assert_eq!(ty, 128, "pin (v6rt): EchoRequestV6");
        assert_eq!(ident, lport, "pin (v6rt): the ident overwrite with the conv's lport");
        assert_eq!(seq, 7, "pin (v6rt): the seq verbatim");
        assert_eq!(data, b"pin6-payload", "pin (v6rt): the payload verbatim");
    }

    // The read: the scripted echo REPLY (gateway → guest, the request's
    // ident) surfaces with the synthesized 40-byte IP6 header.
    push_rx(icmpv6_echo_frame(GW6, GUEST6, false, lport, 7, b"pin6-payload"));
    let mut rbuf = alloc_vec(4096);
    let n = proto::icmp6_read_data(id, &mut rbuf).expect("pin (v6rt): the read") as usize;
    assert_eq!(n, 40 + 8 + 12, "pin (v6rt): the full-packet read (header + message)");
    assert_eq!(rbuf[0] >> 4, 6, "pin (v6rt): the synthesized header's version 6");
    let plen = u16::from_be_bytes([rbuf[4], rbuf[5]]);
    assert_eq!(plen as usize, 8 + 12, "pin (v6rt): ploadlen = the message length");
    assert_eq!(rbuf[6], 58, "pin (v6rt): next header ICMPv6");
    assert_eq!(&rbuf[8..24], &GW6.octets(), "pin (v6rt): src = the sender");
    assert_eq!(&rbuf[24..40], &GUEST6.octets(), "pin (v6rt): dst = the conv's local");
    assert_eq!(rbuf[40], 129, "pin (v6rt): EchoReplyV6");
    assert_eq!(&rbuf[44..46], &lport.to_be_bytes(), "pin (v6rt): the ident dispatch");
    assert_eq!(&rbuf[48..n], b"pin6-payload", "pin (v6rt): the payload verbatim");

    // Teardown.
    ipifc::ctl(ifc_id, b"remove", &[b"fec0::15", b"/64"]).expect("pin (v6rt): the v6 remove");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (v6rt): the core");
        assert!(core.iface.ip_addrs().is_empty(), "pin (v6rt): the remove dropped the smoltcp address");
    }
    ipifc::ctl(ifc_id, b"unbind", &[]).expect("pin (v6rt): unbind");
    conv::conv_close(conv::Proto::Ipifc, ifc_id);
}

/// The headers-mode prefix pin (ICMP_USEAD6, the WRITE-side 40-byte
/// {unused[8], laddr[16], raddr[16]} — the donor's icmpkick6 consumes it;
/// the read side never carries it): a headers conv's write routes by the
/// PREFIX's raddr (not the conv's — dialicmp's RA-listener shape), the
/// message passes UNTOUCHED (no ident overwrite — the headers arm), and
/// the ctl's exact error strings hold.
#[test]
fn icmpv6_headers_mode_prefix_shape() {
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc, proto};

    let ifc_id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (v6hdr): ipifc clone");
    ipifc::ctl(ifc_id, b"bind", &[b"loopback"]).expect("pin (v6hdr): bind");
    {
        let mut g = stack::enter_stack();
        g.core = Some(StackCore::new_scripted(ScriptedDev::new()));
    }
    ipifc::ctl(ifc_id, b"add", &[b"fec0::15", b"/64"]).expect("pin (v6hdr): the v6 add");

    let id = conv::conv_alloc(conv::Proto::Icmp6).expect("pin (v6hdr): icmpv6 clone");
    let _guard = ConvGuard(conv::Proto::Icmp6, id);
    // The ctl surface: an unknown verb errors EXACTLY "unknown control
    // request"; `headers` sets 6.
    let e = proto::ctl_write(conv::Proto::Icmp6, id, b"bogus").expect_err("pin (v6hdr): the unknown verb errors");
    assert_eq!(e, "unknown control request", "pin (v6hdr): the exact string");
    proto::ctl_write(conv::Proto::Icmp6, id, b"headers").expect("pin (v6hdr): headers");
    assert_eq!(icmp6_conv_snapshot(id).1, 6, "pin (v6hdr): headers=6 recorded");

    // dialicmp's shape: connect <mcast>!<type>!r <type> — the conv's
    // raddr is the multicast; a headers-mode write's PREFIX raddr steers
    // the message (the donor's headers arm).  Here: connect to the
    // all-nodes address, then write an echo request whose PREFIX names
    // the gateway.
    let allnodes: [u8; 16] = {
        let mut a = [0u8; 16];
        a[0] = 0xff;
        a[1] = 0x02;
        a[15] = 1;
        a
    };
    let _ = allnodes; // (the connect target is incidental to the prefix steering)
    proto::ctl_write(conv::Proto::Icmp6, id, b"connect fec0::99!1").expect("pin (v6hdr): connect");
    // The write: the 40-byte prefix (unused zeros, laddr = the guest,
    // raddr = the GATEWAY — steering away from the conv's fec0::99) +
    // the bare EchoRequestV6 whose ident must pass UNTOUCHED (headers
    // mode skips the donor's overwrite).
    let mut wbuf = alloc_vec(40);
    wbuf[8..24].copy_from_slice(&GUEST6.octets()); // laddr
    wbuf[24..40].copy_from_slice(&GW6.octets()); // raddr — the prefix steers
    wbuf.extend_from_slice(&[128, 0, 0, 0]); // type 128, code 0, zero cksum
    wbuf.extend_from_slice(&0x55aau16.to_be_bytes()); // the user's ident — UNTOUCHED
    wbuf.extend_from_slice(&0x0003u16.to_be_bytes()); // seq 3
    wbuf.extend_from_slice(b"hdr6");
    let n = proto::icmp6_write_data(id, &wbuf).expect("pin (v6hdr): the write");
    assert_eq!(n as usize, wbuf.len(), "pin (v6hdr): the write count");
    {
        let g = stack::enter_stack();
        let core = g.core.as_ref().expect("pin (v6hdr): the core");
        assert_eq!(core.dev_scripted().tx_log.len(), 1, "pin (v6hdr): one frame out");
        let (src, dst, ty, ident, seq, data) = parse_icmpv6(&core.dev_scripted().tx_log[0]);
        assert_eq!(dst, GW6, "pin (v6hdr): the PREFIX's raddr steered the message");
        assert_eq!(src, GUEST6, "pin (v6hdr): src = smoltcp's RFC 6724 selection (the recorded corner)");
        assert_eq!(ty, 128, "pin (v6hdr): EchoRequestV6");
        assert_eq!(ident, 0x55aa, "pin (v6hdr): the headers-mode ident is UNTOUCHED");
        assert_eq!(seq, 3, "pin (v6hdr): the seq verbatim");
        assert_eq!(data, b"hdr6", "pin (v6hdr): the payload verbatim");
    }

    ipifc::ctl(ifc_id, b"remove", &[b"fec0::15", b"/64"]).expect("pin (v6hdr): remove");
    ipifc::ctl(ifc_id, b"unbind", &[]).expect("pin (v6hdr): unbind");
    conv::conv_close(conv::Proto::Ipifc, ifc_id);
}

/// The ipifc v6 verbs pin: `add6`'s EUI-64 derivation on an ether ifc
/// (ethermedium's pref2addr), the exact donor error strings, `ra6`'s
/// keyword recording (the status line prints it), and `try`'s tentative
/// lifecycle (recorded, NEVER pushed to smoltcp until the confirming
/// add — the DAD window's shape).
#[test]
fn ipifc_v6_verbs_add6_ra6_try() {
    let _serial = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    set_ticks(0);
    take_wake_log();
    {
        let mut g = stack::enter_stack();
        g.core = None;
        g.ethers = [None, None, None, None];
    }
    crate::devip::arp::test_flush();
    use crate::devip::{conv, ipifc};

    // add6 on a MAC-less medium errors "no pref2addr on interface"
    // (the loopback Medium has no pref2addr — the donor's arm).
    let lo_id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (verbs): ipifc clone");
    ipifc::ctl(lo_id, b"bind", &[b"loopback"]).expect("pin (verbs): bind loopback");
    let e = ipifc::ctl(lo_id, b"add6", &[b"fec0::", b"64"]).expect_err("pin (verbs): add6 on loopback errors");
    assert_eq!(e, "no pref2addr on interface", "pin (verbs): the pref2addr arm");
    // The arg-count + parse errors fire before the MAC lookup.
    let e = ipifc::ctl(lo_id, b"add6", &[]).expect_err("pin (verbs): add6 with no args errors");
    assert_eq!(e, "bad arg in system call", "pin (verbs): Ebadarg");
    let e = ipifc::ctl(lo_id, b"add6", &[b"10.0.0.1"]).expect_err("pin (verbs): a v4 prefix errors");
    assert_eq!(e, "bad ipv6 address", "pin (verbs): the not-v6 arm");
    let e = ipifc::ctl(lo_id, b"add6", &[b"fe80::1", b"64"]).expect_err("pin (verbs): link-local errors");
    assert_eq!(e, "ipv6 prefix is link-local", "pin (verbs): the link-local arm");
    let e = ipifc::ctl(lo_id, b"add6", &[b"fec0::", b"64", b"1", b"1", b"5", b"9"]).expect_err("pin (verbs): validlt<preflt errors");
    assert_eq!(e, "valid ipv6 lifetime less than preferred lifetime", "pin (verbs): the lifetime arm");
    ipifc::ctl(lo_id, b"unbind", &[]).expect("pin (verbs): unbind loopback");
    conv::conv_close(conv::Proto::Ipifc, lo_id);

    // The ether leg: the scripted ether core + the test ifc record (the
    // live netif machinery is absent on the host — the pin's seam).
    crate::devip::stack::install_test_ether(StackCore::new_scripted_ether(
        crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC),
    ));
    let et_id = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (verbs): ether ipifc clone");
    crate::devip::ipifc::test_bind_ether(et_id);

    // add6 fec0:: 64 → the EUI-64 derivation of the scripted MAC
    // (52:54:00:12:34:56 → 5254:00ff:fe12:3456 — the U/L bit (0x02) is
    // already set in 0x52, so the |0x2 leaves the first octet unchanged).
    ipifc::ctl(et_id, b"add6", &[b"fec0::", b"64"]).expect("pin (verbs): add6");
    let eui64: [u8; 16] = [
        0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0x52, 0x54, 0x00, 0xff, 0xfe, 0x12, 0x34, 0x56,
    ];
    {
        let g = stack::enter_stack();
        let core = g.core_ref(stack::CoreSel::Ether(0)).expect("pin (verbs): the ether core");
        assert!(
            core.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address() == smoltcp::wire::Ipv6Address::from(eui64))),
            "pin (verbs): the EUI-64 address reached the ether iface — got {:?}",
            core.iface.ip_addrs()
        );
    }

    // ra6: record + the status line prints it; the error arms.
    let e = ipifc::ctl(et_id, b"ra6", &[b"recvra"]).expect_err("pin (verbs): an odd field count errors");
    assert_eq!(e, "bad arg in system call", "pin (verbs): the odd-count arm");
    let e = ipifc::ctl(et_id, b"ra6", &[b"bogus", b"1"]).expect_err("pin (verbs): an unknown keyword errors");
    assert_eq!(e, "bad arg in system call", "pin (verbs): the unknown-keyword arm");
    ipifc::ctl(et_id, b"ra6", &[b"maxraint", b"100", b"minraint", b"200"]).expect_err("pin (verbs): maxraint<minraint errors");
    ipifc::ctl(et_id, b"ra6", &[b"recvra", b"1", b"mflag", b"1", b"maxraint", b"700000", b"ttl", b"64"])
        .expect("pin (verbs): the ra6 record");
    let status = ipifc::status(et_id);
    let text = std::string::String::from_utf8_lossy(&status).into_owned();
    assert!(text.contains("sendra 0 recvra 1"), "pin (verbs): the status line carries recvra: {text:?}");
    assert!(text.contains("mflag 1"), "pin (verbs): mflag recorded");
    assert!(text.contains("maxraint 700000"), "pin (verbs): maxraint recorded");
    assert!(text.contains("ttl 64"), "pin (verbs): ttl recorded");
    // The maxraint<minraint restore held: the earlier rejected write
    // restored the defaults (minraint 200000 < maxraint 700000 now).
    assert!(text.contains("minraint 200000"), "pin (verbs): the rejected pair was restored: {text:?}");

    // try: the tentative lifc is recorded (the DAD window's model
    // visibility) but NEVER pushed to smoltcp; the confirming add pushes
    // it (the DAD tail).
    let try6 = "fe80::9"; // link-local is FINE for try (the link-local
                          // bar is add6's; ipifcadd has no such check)
    let try6_addr: [u8; 16] = [0xfe, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9];
    ipifc::ctl(et_id, b"try", &[try6.as_bytes(), b"/64"]).expect("pin (verbs): try");
    {
        let g = stack::enter_stack();
        let core = g.core_ref(stack::CoreSel::Ether(0)).expect("pin (verbs): the ether core");
        assert!(
            !core.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address() == smoltcp::wire::Ipv6Address::from(try6_addr))),
            "pin (verbs): a tentative address is NEVER pushed to smoltcp (the DAD window)"
        );
    }
    // The tentative is visible in the model (the status line's per-address
    // list carries it).
    let status = ipifc::status(et_id);
    let text = std::string::String::from_utf8_lossy(&status).into_owned();
    assert!(text.contains("fe80::9"), "pin (verbs): the tentative lifc is model-visible: {text:?}");
    // The confirming add (the quiet DAD window's tail): pushed now.
    ipifc::ctl(et_id, b"add", &[try6.as_bytes(), b"/64"]).expect("pin (verbs): the confirming add");
    {
        let g = stack::enter_stack();
        let core = g.core_ref(stack::CoreSel::Ether(0)).expect("pin (verbs): the ether core");
        assert!(
            core.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address() == smoltcp::wire::Ipv6Address::from(try6_addr))),
            "pin (verbs): the confirming add pushed the address; got {:?}",
            core.iface.ip_addrs()
        );
    }

    // Teardown: drop the ifc record + close (the scripted ether core is
    // the pin's own; the next pin's fresh_scripted_stack clears it).
    crate::devip::ipifc::test_unbind_ether();
    conv::conv_close(conv::Proto::Ipifc, et_id);
}


// ---------------------------------------------------------------------------
// Capacity: the stack's NET_WAITERS /
// PENDING_WAKES WaitSet and the conv's per-conv WaitPids must hold
// EVERY possible waiter — one per proc, `MAX_WAITERS` slots (512, or
// 2,048 under the churn profile) — and the
// full arm must be LOUD (counted + reported, never a silent drop,
// never a panic).  Pure-struct pins over the same contract the netif
// home pins (devether_tests.rs): each set is driven directly, never
// through the seam's statics (no publish, no hooks — Pitfall 8).
// ---------------------------------------------------------------------------

/// stack::WaitSet — the table-sized capacity (every slot's worth of
/// distinct pids register and all come back on take; 512 by default,
/// 2,048 under the churn profile).
#[test]
fn stack_waitset_retains_the_whole_proc_table_and_take_returns_all() {
    let mut ws = stack::WaitSet::new();
    let cap = crate::MAX_WAITERS as u64;
    for pid in 1..=cap {
        ws.register(pid);
    }
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = ws.take(&mut out);
    assert_eq!(
        n as u64, cap,
        "every slot's worth of distinct live pids register (the set is sized to the table)"
    );
    let mut seen: Vec<u64> = out[..n].to_vec();
    seen.sort_unstable();
    assert_eq!(seen, (1..=cap).collect::<Vec<u64>>(), "no pid silently dropped");
}

/// stack::WaitSet — the first registration beyond capacity hits the
/// full arm: the table-sized prefix survives, the drop is loud, never a
/// panic.
#[test]
fn stack_waitset_beyond_capacity_registration_is_loudly_dropped() {
    let mut ws = stack::WaitSet::new();
    let cap = crate::MAX_WAITERS as u64;
    for pid in 1..=cap + 1 {
        ws.register(pid);
    }
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = ws.take(&mut out);
    assert_eq!(
        n as u64, cap,
        "the table-sized prefix survives; only the beyond-capacity registration drops"
    );
    // The loud arm's observable: the beyond-capacity drop is counted
    // (and reported on the console in-kernel) — never silent.
    assert_eq!(
        ws.dropped(),
        1,
        "the beyond-capacity registration's drop is counted and reported, not silent"
    );
}

/// stack::WaitSet — the register contract below capacity is unchanged
/// (duplicates idempotent, pid 0 ignored, take drains).
#[test]
fn stack_waitset_duplicate_and_zero_registrations_stay_idempotent() {
    let mut ws = stack::WaitSet::new();
    ws.register(7);
    ws.register(7);
    ws.register(0);
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = ws.take(&mut out);
    assert_eq!(n, 1, "duplicate and zero registrations add nothing");
    assert_eq!(out[0], 7);
    let n2 = ws.take(&mut out);
    assert_eq!(n2, 0, "take drains the set");
    assert_eq!(ws.dropped(), 0, "below capacity nothing is ever dropped");
}

/// conv::WaitPids (the per-conv blocked-reader set — the third WaitSet
/// copy) — the table-sized capacity.
#[test]
fn conv_waitset_retains_the_whole_proc_table_and_take_returns_all() {
    let mut wp = crate::devip::conv::WaitPids::new();
    let cap = crate::MAX_WAITERS as u64;
    for pid in 1..=cap {
        wp.register(pid);
    }
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = wp.take(&mut out);
    assert_eq!(
        n as u64, cap,
        "every slot's worth of distinct live pids register (the set is sized to the table)"
    );
    let mut seen: Vec<u64> = out[..n].to_vec();
    seen.sort_unstable();
    assert_eq!(seen, (1..=cap).collect::<Vec<u64>>(), "no pid silently dropped");
}

/// conv::WaitPids — the first registration beyond capacity hits the
/// full arm: the table-sized prefix survives, the drop is loud, never a
/// panic.
#[test]
fn conv_waitset_beyond_capacity_registration_is_loudly_dropped() {
    let mut wp = crate::devip::conv::WaitPids::new();
    let cap = crate::MAX_WAITERS as u64;
    for pid in 1..=cap + 1 {
        wp.register(pid);
    }
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = wp.take(&mut out);
    assert_eq!(
        n as u64, cap,
        "the table-sized prefix survives; only the beyond-capacity registration drops"
    );
    // The loud arm's observable: the beyond-capacity drop is counted
    // (and reported on the console in-kernel) — never silent.
    assert_eq!(
        wp.dropped(),
        1,
        "the beyond-capacity registration's drop is counted and reported, not silent"
    );
}

/// conv::WaitPids — the register contract below capacity is unchanged
/// (duplicates idempotent, pid 0 ignored, take drains).
#[test]
fn conv_waitset_duplicate_and_zero_registrations_stay_idempotent() {
    let mut wp = crate::devip::conv::WaitPids::new();
    wp.register(7);
    wp.register(7);
    wp.register(0);
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = wp.take(&mut out);
    assert_eq!(n, 1, "duplicate and zero registrations add nothing");
    assert_eq!(out[0], 7);
    let n2 = wp.take(&mut out);
    assert_eq!(n2, 0, "take drains the set");
    assert_eq!(wp.dropped(), 0, "below capacity nothing is ever dropped");
}

/// stack::WaitSet — more waiters than one `WAKE_BATCH` chunk drain
/// whole and in order (the set is sized to the proc table, 2,048 under
/// the churn profile; its drains read it in chunks, never onto the
/// stack whole).
#[test]
fn stack_waitset_drains_whole_in_chunks() {
    let mut ws = stack::WaitSet::new();
    let total = (3 * crate::WAKE_BATCH + 5) as u64;
    for pid in 1..=total {
        ws.register(pid);
    }
    let mut seen = Vec::new();
    let mut cursor = 0;
    let mut out = [0u64; crate::WAKE_BATCH];
    let mut reads = 0;
    while cursor < crate::MAX_WAITERS {
        let n = ws.take_from(&mut cursor, &mut out);
        seen.extend_from_slice(&out[..n]);
        reads += 1;
    }
    assert_eq!(seen, (1..=total).collect::<Vec<u64>>(), "every waiter once, in slot order");
    // 197 waiters: three full chunks, then a fourth that runs past them
    // to the end of the set — at most MAX_WAITERS / WAKE_BATCH reads.
    assert_eq!(reads, 4, "a read fills its chunk or reaches the end of the set");
}

/// conv::WaitPids — the chunked drain, and `drain_into`, the collector
/// the unbind and stale-close sweeps gather pids with (no stack buffer).
#[test]
fn conv_waitpids_drain_whole_in_chunks_and_drain_into_collects_all() {
    let mut wp = crate::devip::conv::WaitPids::new();
    let total = (3 * crate::WAKE_BATCH + 5) as u64;
    for pid in 1..=total {
        wp.register(pid);
    }
    let mut seen = Vec::new();
    let mut cursor = 0;
    let mut out = [0u64; crate::WAKE_BATCH];
    while cursor < crate::MAX_WAITERS {
        let n = wp.take_from(&mut cursor, &mut out);
        seen.extend_from_slice(&out[..n]);
    }
    assert_eq!(seen, (1..=total).collect::<Vec<u64>>(), "the chunked drain: every waiter once");

    for pid in 1..=130u64 {
        wp.register(pid);
    }
    let mut collected = Vec::new();
    wp.drain_into(&mut collected);
    assert_eq!(
        collected,
        (1..=130).collect::<Vec<u64>>(),
        "drain_into: every waiter, in slot order"
    );
    assert_eq!(wp.take(&mut out), 0, "and the set is empty");
}

/// `stack::drain_and_wake` — the stack's wake set drains in chunks and
/// wakes every waiter, the lock released before each wake (a local lock
/// of the seam's own rank stands in for NET_WAITERS; the stub hooks
/// record the wakes).  An empty set wakes nobody.
#[test]
fn stack_drain_and_wake_wakes_every_waiter_in_chunks() {
    let _seam = SEAM_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ensure_hooks();
    WAKE_LOG.lock().unwrap().clear();
    let set = crate::mcslock::IrqSpinLock::new(
        "pin_waiters",
        crate::smp::LockRank::NetIrq,
        stack::WaitSet::new(),
    );
    let total = (3 * crate::WAKE_BATCH + 5) as u64;
    {
        let node = crate::mcslock::LockNode::new();
        let mut g = set.lock(&node);
        for pid in 1..=total {
            g.register(pid);
        }
    }
    assert!(stack::drain_and_wake(&set), "waiters were woken");
    assert_eq!(
        WAKE_LOG.lock().unwrap().clone(),
        (1..=total).collect::<Vec<u64>>(),
        "every waiter, once, in slot order — three chunks and a remainder"
    );
    assert!(!stack::drain_and_wake(&set), "nothing left: no wake");
    WAKE_LOG.lock().unwrap().clear();
}

// ---------------------------------------------------------------------------
// TCP and UDP over IPv6 — the v6 twins of the pins
// above, on the same scripted stack with a v6 address beside the v4 one.
// The devip 16-byte form of a real v6 address is its own octets.
// ---------------------------------------------------------------------------

/// The scripted v6 peer (the local is the ipifc pins' GUEST6, fec0::15).
const PEER6: Ipv6Address = Ipv6Address::new(0xfec0, 0, 0, 0, 0, 0, 0, 0x16);

fn set_guest_addr6() {
    let mut g = stack::enter_stack();
    let core = g.core.as_mut().expect("pin: stack installed");
    core.iface.update_ip_addrs(|addrs| {
        addrs.push(IpCidr::Ipv6(Ipv6Cidr::new(GUEST6, 64))).expect("pin: addr fits");
    });
}

fn v6(a: Ipv6Address) -> [u8; 16] {
    a.octets()
}

/// Craft a bare-IPv6 UDP datagram with a valid checksum.
fn udp6_frame(src: Ipv6Address, dst: Ipv6Address, sport: u16, dport: u16, payload: &[u8]) -> Vec<u8> {
    let mut bytes = alloc_vec(40 + 8 + payload.len());
    {
        let mut ip = Ipv6Packet::new_unchecked(&mut bytes);
        Ipv6Repr {
            src_addr: src,
            dst_addr: dst,
            next_header: IpProtocol::Udp,
            payload_len: 8 + payload.len(),
            hop_limit: 64,
        }
        .emit(&mut ip);
    }
    let mut udp = UdpPacket::new_unchecked(&mut bytes[40..]);
    UdpRepr { src_port: sport, dst_port: dport }.emit(
        &mut udp,
        &IpAddress::Ipv6(src),
        &IpAddress::Ipv6(dst),
        payload.len(),
        |b| b.copy_from_slice(payload),
        &ChecksumCapabilities::default(),
    );
    bytes
}

/// Craft a bare-IPv6 TCP segment with a valid checksum.
fn tcp6_frame(
    src: Ipv6Address,
    dst: Ipv6Address,
    sport: u16,
    dport: u16,
    seq: i32,
    ack: Option<i32>,
    control: TcpControl,
    payload: &[u8],
) -> Vec<u8> {
    let repr = TcpRepr {
        src_port: sport,
        dst_port: dport,
        seq_number: TcpSeqNumber(seq),
        ack_number: ack.map(TcpSeqNumber),
        control,
        window_len: 65535,
        window_scale: None,
        max_seg_size: None,
        sack_permitted: false,
        sack_ranges: [None, None, None],
        timestamp: None,
        payload,
    };
    let mut bytes = alloc_vec(40 + repr.buffer_len());
    {
        let mut ip = Ipv6Packet::new_unchecked(&mut bytes);
        Ipv6Repr {
            src_addr: src,
            dst_addr: dst,
            next_header: IpProtocol::Tcp,
            payload_len: repr.buffer_len(),
            hop_limit: 64,
        }
        .emit(&mut ip);
    }
    repr.emit(
        &mut TcpPacket::new_unchecked(&mut bytes[40..]),
        &IpAddress::Ipv6(src),
        &IpAddress::Ipv6(dst),
        &ChecksumCapabilities::default(),
    );
    bytes
}

/// The n-th captured TX frame, as the scripted device logged it.
fn tx_frame(n: usize) -> Vec<u8> {
    let g = stack::enter_stack();
    let core = g.core.as_ref().expect("pin: stack installed");
    core.dev_scripted().tx_log[n].clone()
}

/// Parse a captured bare-IPv6 frame's TCP leg: (src, dst, sport, dport,
/// seq, ack, syn).
fn parse_tcp6(frame: &[u8]) -> (Ipv6Address, Ipv6Address, u16, u16, i32, Option<i32>, bool) {
    let ip = Ipv6Packet::new_checked(frame).expect("pin: ipv6 parse");
    let tcp = TcpPacket::new_checked(ip.payload()).expect("pin: tcp parse");
    (
        ip.src_addr(),
        ip.dst_addr(),
        tcp.src_port(),
        tcp.dst_port(),
        tcp.seq_number().0,
        if tcp.ack() { Some(tcp.ack_number().0) } else { None },
        tcp.syn(),
    )
}

/// Parse a captured bare-IPv6 frame's UDP leg: (src, dst, sport, dport,
/// payload).
fn parse_udp6(frame: &[u8]) -> (Ipv6Address, Ipv6Address, u16, u16, Vec<u8>) {
    let ip = Ipv6Packet::new_checked(frame).expect("pin: ipv6 parse");
    let udp = UdpPacket::new_checked(ip.payload()).expect("pin: udp parse");
    (ip.src_addr(), ip.dst_addr(), udp.src_port(), udp.dst_port(), udp.payload().to_vec())
}

/// A UDP datagram from a v6 sender, read by an announced headers-mode
/// conv: the 52-byte prefix carries both addresses as v6 octets and the
/// sender's port.
#[test]
fn udp_v6_headers_mode_synthesizes_the_prefix_with_v6_addresses() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    set_guest_addr6();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(Proto::Udp, id, b"announce 7").expect("pin (v6e): announce");
    crate::devip::proto::ctl_write(Proto::Udp, id, b"headers").expect("pin (v6e): headers");
    push_rx(udp6_frame(PEER6, GUEST6, 4321, 7, b"v6 payload"));
    stack::drive_stack();

    let mut buf = [0u8; 128];
    let n = crate::devip::proto::udp_read_data(id, &mut buf).expect("pin (v6e): read delivers") as usize;
    assert_eq!(n, 52 + 10, "pin (v6e): one datagram, prefix + payload");
    assert_eq!(&buf[0..16], &v6(PEER6), "pin (v6e): raddr, v6 as it is");
    assert_eq!(&buf[16..32], &v6(GUEST6), "pin (v6e): laddr (the receiving address)");
    assert_eq!(&buf[32..48], &v6(GUEST6), "pin (v6e): ifcaddr");
    assert_eq!(&buf[48..50], &4321u16.to_be_bytes(), "pin (v6e): rport big-endian");
    assert_eq!(&buf[50..52], &7u16.to_be_bytes(), "pin (v6e): lport big-endian");
    assert_eq!(&buf[52..n], b"v6 payload", "pin (v6e): the payload verbatim");
}

/// A v6 datagram to an announced (non-headers) conv spawns a conv of the
/// sender's v6 quad, and the reply on it leaves as a v6 datagram to the
/// sender.
#[test]
fn udp_v6_datagram_spawns_a_v6_quad_and_the_reply_leaves_as_v6() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    set_guest_addr6();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(Proto::Udp, id, b"announce 7").expect("pin (v6sp): announce");

    push_rx(udp6_frame(PEER6, GUEST6, 5000, 7, b"one"));
    stack::drive_stack();
    crate::devip::proto::udp_rx_drain();
    assert_eq!(udp_conv_snapshot(id).7, 1, "pin (v6sp): one incall");
    let nid = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        t.table(Proto::Udp)[id].incall[0]
    };
    let spawned = udp_conv_snapshot(nid);
    assert_eq!(spawned.0, crate::devip::conv::ConvState::Connected, "pin (v6sp): Connected");
    assert_eq!(spawned.4, v6(PEER6), "pin (v6sp): raddr is the v6 sender");
    assert_eq!(spawned.5, 5000, "pin (v6sp): the sender's port");

    let base = tx_count();
    crate::devip::proto::udp_write_data(nid, b"reply").expect("pin (v6sp): the reply goes out");
    let sent = tx_count();
    assert!(sent > base, "pin (v6sp): a frame left");
    let (src, dst, sport, dport, payload) = parse_udp6(&tx_frame(sent - 1));
    assert_eq!((src, dst), (GUEST6, PEER6), "pin (v6sp): v6 to v6, from the interface's v6 address");
    assert_eq!((sport, dport), (7, 5000), "pin (v6sp): the announced port back to the sender's");
    assert_eq!(payload, b"reply", "pin (v6sp): the payload verbatim");
    let qid = crate::dat::Qid {
        path: crate::devip::qid(Proto::Udp.index(), id as u64, crate::devip::QLISTEN),
        vers: 0,
        typ: crate::dat::QTFILE,
    };
    let lc = crate::dat::Chan::new(crate::dat::DEV_IP, qid, crate::dat::OREAD);
    let nc = crate::devip::open(&lc, crate::dat::OREAD).expect("pin (v6sp): listen open");
    crate::devip::close(&nc);
}

/// The bracketed dial text parses as the unbracketed one does: a UDP
/// conv connected to `[v6]!port` records the v6 remote, and its write
/// leaves as a v6 datagram.
#[test]
fn udp_v6_connect_with_brackets_records_the_quad_and_writes_v6() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    set_guest_addr6();
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(Proto::Udp, id, b"connect [fec0::16]!9")
        .expect("pin (v6c): the bracketed connect");
    let snap = udp_conv_snapshot(id);
    assert_eq!(snap.0, crate::devip::conv::ConvState::Connected, "pin (v6c): Connected");
    assert_eq!(snap.4, v6(PEER6), "pin (v6c): raddr, the bracket's address");
    assert_eq!(snap.5, 9, "pin (v6c): rport");
    // The scripted stack's address is set on the interface directly, not
    // through the self table, so findlocalip records IPnoaddr and smoltcp
    // picks the source. On a guest, `add` records it on the conversation.
    assert_eq!(snap.2, crate::devip::IP_NOADDR, "pin (v6c): laddr, IPnoaddr on the scripted stack");
    let base = tx_count();
    crate::devip::proto::udp_write_data(id, b"out").expect("pin (v6c): the write goes out");
    let (src, dst, sport, dport, payload) = parse_udp6(&tx_frame(tx_count() - 1));
    assert_eq!((src, dst, dport), (GUEST6, PEER6, 9), "pin (v6c): a v6 datagram to the bracketed remote");
    assert!(sport != 0 && payload == b"out", "pin (v6c): from an assigned local port, the payload verbatim");
    assert!(tx_count() > base);
}

/// A TCP connect to a v6 remote: the SYN leaves as v6, the scripted
/// v6 SYN-ACK answered from inside the park, the conv Established with
/// the v6 quad.
#[test]
fn tcp_v6_connect_blocks_until_established_with_the_v6_quad() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    set_guest_addr6();
    let (id, _guard) = alloc_tcp_conv();
    let before = block_count();
    set_on_block(move || {
        let (src, dst, sport, _, seq, ack, syn) = parse_tcp6(&tx_frame(tx_count() - 1));
        assert!(syn && ack.is_none(), "pin (v6conn): the SYN left before the park's answer");
        assert_eq!((src, dst), (GUEST6, PEER6), "pin (v6conn): the SYN is v6");
        push_rx(tcp6_frame(PEER6, GUEST6, 1234, sport, PEER_ISN, Some(seq + 1), TcpControl::Syn, &[]));
    });
    crate::devip::proto::ctl_write(Proto::Tcp, id, b"connect [fec0::16]!1234")
        .expect("pin (v6conn): the bracketed connect");
    assert!(block_count() > before, "pin (v6conn): the connect BLOCKED — the answer fired from inside the park");
    let snap = tcp_conv_snapshot(id);
    assert_eq!(snap.0, ConvState::Connected, "pin (v6conn): Connected at the file level");
    assert_eq!(snap.3, v6(PEER6), "pin (v6conn): raddr recorded as v6");
    assert_eq!(snap.4, 1234, "pin (v6conn): rport recorded");
    assert_eq!(snap.1, crate::devip::IP_NOADDR, "pin (v6conn): laddr, IPnoaddr on the scripted stack (the SYN named the source)");
    assert_eq!(tcp_sock_state(id), Some(tcp::State::Established));
}

/// An incoming v6 call: the accept pool takes the v6 SYN, answers v6,
/// and the listen open pops it as a new conv carrying the v6 quad.
#[test]
fn tcp_v6_incoming_call_pops_from_the_pool_with_the_v6_quad() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    set_guest_addr6();
    let (id, _guard) = alloc_tcp_conv();
    crate::devip::proto::ctl_write(Proto::Tcp, id, b"announce 7").expect("pin (v6pop): announce");
    let base = tx_count();
    push_rx(tcp6_frame(PEER6, GUEST6, 1111, 7, 500, None, TcpControl::Syn, &[]));
    stack::drive_stack();
    assert_eq!(tcp_pool_listening(id), Some(127), "pin (v6pop): the SYN occupied a member");
    let (src, dst, sport, dport, _, ack, syn) = parse_tcp6(&tx_frame(base));
    assert_eq!((src, dst, sport, dport), (GUEST6, PEER6, 7, 1111), "pin (v6pop): the SYN-ACK is v6, to the caller");
    assert!(syn && ack.is_some(), "pin (v6pop): a SYN-ACK");

    let nc = crate::devip::open(&tcp_listen_chan(id), crate::dat::OREAD).expect("pin (v6pop): listen open");
    let nid = ((nc.qid.path >> 5) & 0xfff) as usize;
    assert_ne!(nid, id, "pin (v6pop): the pop materialized a NEW conv");
    let nsnap = tcp_conv_snapshot(nid);
    assert_eq!(nsnap.3, v6(PEER6), "pin (v6pop): the call's raddr, v6");
    assert_eq!(nsnap.4, 1111, "pin (v6pop): the call's rport");
    assert_eq!(nsnap.2, 7, "pin (v6pop): the accepted conv's lport is the announced one");
    // The pop reads both endpoints off the socket, so the conv's laddr
    // is the interface's v6 address whatever the self table holds.
    assert_eq!(nsnap.1, v6(GUEST6), "pin (v6pop): the accepted conv's laddr, v6");
    crate::devip::close(&nc);
}

/// Loopback selection follows the remote family regardless of whether
/// 127.0.0.1 or ::1 was configured first.
#[test]
fn find_local_ip_takes_the_loopback_class_in_the_remote_s_family() {
    use crate::devip::{conv, ipifc};
    let _serial = fresh_scripted_stack();
    let ifc = conv::conv_alloc(conv::Proto::Ipifc).expect("pin (lo6): ipifc clone");
    // The real medium's model (bind needs its own loopback core); the
    // device is swapped for the scripted one after, as the v6rt pin does.
    {
        let mut g = stack::enter_stack();
        g.core = None;
    }
    ipifc::ctl(ifc, b"bind", &[b"loopback"]).expect("pin (lo6): bind");
    {
        let mut g = stack::enter_stack();
        g.core = Some(StackCore::new_scripted(ScriptedDev::new()));
    }
    let lo6 = crate::devip::parse_ip(b"::1").expect("::1 parses");
    let lo4 = crate::devip::parse_ip(b"127.0.0.1").expect("127.0.0.1 parses");
    // IPv4 first.
    ipifc::ctl(ifc, b"add", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (lo6): the v4 add");
    ipifc::ctl(ifc, b"add", &[b"::1", b"/128"]).expect("pin (lo6): the v6 add");
    assert_eq!(ipifc::find_local_ip(&lo6), lo6, "pin (lo6): a v6 loopback remote gets ::1");
    assert_eq!(ipifc::find_local_ip(&lo4), lo4, "pin (lo6): a v4 loopback remote gets 127.0.0.1");
    // A v6 connect in that state records ::1 as its local, and its
    // datagram leaves from ::1.
    let (id, _guard) = alloc_udp_conv();
    crate::devip::proto::ctl_write(Proto::Udp, id, b"connect [::1]!9").expect("pin (lo6): the connect");
    assert_eq!(udp_conv_snapshot(id).2, v6(Ipv6Address::new(0, 0, 0, 0, 0, 0, 0, 1)), "pin (lo6): laddr ::1");
    crate::devip::proto::udp_write_data(id, b"lo6").expect("pin (lo6): the write goes out");
    let (src, dst, _, dport, _) = parse_udp6(&tx_frame(tx_count() - 1));
    assert_eq!((src, dst, dport), (Ipv6Address::new(0, 0, 0, 0, 0, 0, 0, 1), Ipv6Address::new(0, 0, 0, 0, 0, 0, 0, 1), 9), "pin (lo6): from ::1 to ::1");

    // Teardown (the v6rt pin's): the addresses, the binding, the conv.
    drop(_guard);
    ipifc::ctl(ifc, b"remove", &[b"::1", b"/128"]).expect("pin (lo6): the v6 remove");
    ipifc::ctl(ifc, b"remove", &[b"127.0.0.1", b"255.0.0.0"]).expect("pin (lo6): the v4 remove");
    ipifc::ctl(ifc, b"unbind", &[]).expect("pin (lo6): unbind");
    conv::conv_close(conv::Proto::Ipifc, ifc);
}

/// A connect the protocol refuses before any handshake — here a tcp
/// remote port 0 (smoltcp's Unaddressable) — is a connect that never was:
/// the conv goes back to Idle and can retry. Handshake failure instead
/// leaves the conversation Connected with a recorded reason.
#[test]
fn a_connect_that_fails_before_the_handshake_leaves_the_conv_idle() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let (id, _guard) = alloc_tcp_conv();
    let err = proto::ctl_write(Proto::Tcp, id, b"connect 10.0.0.2!0")
        .err()
        .expect("pin (idle): remote port 0: the connect fails before a SYN");
    assert_eq!(err, "connection timed out", "pin (idle): the Unaddressable mapping");
    let snap = tcp_conv_snapshot(id);
    assert_eq!(snap.0, ConvState::Idle, "pin (idle): Idle, as before the verb");
    assert_eq!(snap.1, crate::devip::IP_NOADDR, "pin (idle): laddr cleared");
    assert_eq!(snap.2, 0, "pin (idle): lport cleared");
    assert_eq!(snap.3, crate::devip::IP_NOADDR, "pin (idle): raddr cleared");
    assert_eq!(snap.4, 0, "pin (idle): rport cleared");
    assert!(!snap.5, "pin (idle): no hangup — nothing hung on a conv that never connected");
    assert_eq!(tx_count(), 0, "pin (idle): no SYN left");
    // The same conv connects again.
    scripted_connect(id, 1234);
    assert_eq!(tcp_conv_snapshot(id).0, ConvState::Connected, "pin (idle): the retry on the same conv");
    assert_eq!(tcp_conv_snapshot(id).4, 1234, "pin (idle): the retry's remote");
}

// ---------------------------------------------------------------------------
// Pin: a silent peer's TCP read honors the caller's deadline.  The timed
// block advances the scripted clock, so the next probe returns the
// donor's Etimedout text instead of parking forever.
// ---------------------------------------------------------------------------

#[test]
fn tcp_read_deadline_times_out_on_a_silent_listener() {
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    set_ticks(0);
    let (id, _guard) = alloc_tcp_conv();
    proto::ctl_write(Proto::Tcp, id, b"announce 9").expect("pin (deadline): announce");
    let e = proto::tcp_read_data_deadline(id, &mut [0u8; 8], 50)
        .expect_err("pin (deadline): the silent peer times out");
    assert_eq!(e, "connection timed out", "pin (deadline): the donor's Etimedout text");
}

#[test]
fn udp_addmulti_joins_the_ether_group_and_registers_its_mac() {
    let _serial = fresh_scripted_stack();
    crate::devip::stack::install_test_ether(StackCore::new_scripted_ether(
        crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC),
    ));
    let id = crate::devip::conv::conv_alloc(Proto::Udp).expect("udp conv");
    let mut group = [0u8; 16];
    group[10] = 0xff;
    group[11] = 0xff;
    group[12] = 239;
    group[13] = 9;
    group[14] = 9;
    group[15] = 9;
    let mac = crate::netif::multicast_mac(&group).expect("group mac");
    crate::devip::proto::ctl_write(Proto::Udp, id, b"addmulti 239.9.9.9 10.0.0.1")
        .expect("addmulti joins the group");
    assert!(crate::netif::multicast_has(mac), "the software RX filter subscribes the derived MAC");
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        assert!(
            t.table(Proto::Udp)[id].mcast.iter().any(|(m, _)| *m == group),
            "the conv records the membership"
        );
    }
    crate::devip::proto::ctl_write(Proto::Udp, id, b"remmulti 10.0.0.1")
        .expect("remmulti leaves the membership");
    assert!(!crate::netif::multicast_has(mac));
    crate::devip::conv::conv_close(Proto::Udp, id);
}

#[test]
fn ether_bind_derives_the_eui64_link_local_address() {
    let got = stack::link_local_addr_for_test(GUEST_MAC);
    let expected = smoltcp::wire::Ipv6Address::new(0xfe80, 0, 0, 0, 0x5054, 0x00ff, 0xfe12, 0x3456);
    assert_eq!(got, expected.octets(), "the fe80::/64 EUI-64 address");
}

#[test]
fn ipifc_remove_hangs_up_tcp_bound_to_the_removed_address() {
    let _serial = fresh_scripted_stack();
    crate::devip::stack::install_test_ether(StackCore::new_scripted_ether(
        crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC),
    ));
    let ifc = crate::devip::conv::conv_alloc(Proto::Ipifc).expect("ifc conv");
    crate::devip::ipifc::test_bind_ether(ifc);
    crate::devip::ipifc::ctl(ifc, b"add", &[b"10.0.0.1", b"255.255.255.0"])
        .expect("add the local address");

    let tcp = crate::devip::conv::conv_alloc(Proto::Tcp).expect("tcp conv");
    {
        let node = crate::mcslock::LockNode::new();
        let mut t = crate::devip::conv::TABLES.lock(&node);
        let c = &mut t.table_mut(Proto::Tcp)[tcp];
        c.sel = stack::CoreSel::Ether(0);
        c.laddr[10] = 0xff;
        c.laddr[11] = 0xff;
        c.laddr[12] = 10;
        c.laddr[13] = 0;
        c.laddr[14] = 0;
        c.laddr[15] = 1;
    }
    crate::devip::ipifc::ctl(ifc, b"remove", &[b"10.0.0.1", b"255.255.255.0"])
        .expect("remove the local address");
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        let c = &t.table(Proto::Tcp)[tcp];
        assert!(
            c.hangup.as_deref() == Some(b"devip: local address removed"),
            "the bound TCP conv is hung up, not black-holed"
        );
    }
    crate::devip::conv::conv_close(Proto::Tcp, tcp);
    crate::devip::ipifc::test_unbind_ether();
    crate::devip::conv::conv_close(Proto::Ipifc, ifc);
}

#[test]
fn link_change_flushes_the_neighbor_view_and_bumps_generation() {
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    // Seed one view entry through the public test seam's peer table.
    crate::devip::arp::test_seed([10, 0, 0, 2], [0x52, 0x54, 0, 0, 0, 2]);
    assert_eq!(crate::devip::arp::test_len(), 1);
    let before = crate::netif::link_generation();
    crate::devether::on_link_change(false);
    assert_eq!(crate::netif::link_generation(), before + 1);
    crate::devip::stack::drain_link_debt_for_test();
    assert_eq!(crate::devip::arp::test_len(), 0, "the stale neighbor view is flushed");
    crate::devip::arp::test_flush();
}

#[test]
fn ipifc_remove_tears_down_announced_tcp_accept_pool_and_wakes_via_hooks() {
    let _serial = fresh_scripted_stack();
    crate::devip::stack::install_test_ether(StackCore::new_scripted_ether(
        crate::devip::phyadapt::ScriptedEtherDev::new(GUEST_MAC),
    ));
    let ifc = crate::devip::conv::conv_alloc(Proto::Ipifc).expect("ifc conv");
    crate::devip::ipifc::test_bind_ether(ifc);
    crate::devip::ipifc::ctl(ifc, b"add", &[b"10.0.0.1", b"255.255.255.0"])
        .expect("add 10.0.0.1");

    let tcp = crate::devip::conv::conv_alloc(Proto::Tcp).expect("tcp listener");
    crate::devip::proto::ctl_write(Proto::Tcp, tcp, b"announce 10.0.0.1!8080")
        .expect("announce on 10.0.0.1!8080");
    {
        let g = stack::enter_stack();
        let ether = g.ethers[0].as_ref().expect("ether core");
        assert!(
            ether.sockets.iter().count() > 0,
            "AcceptPool listening sockets must exist in ether core"
        );
    }
    {
        let node = crate::mcslock::LockNode::new();
        let mut t = crate::devip::conv::TABLES.lock(&node);
        t.table_mut(Proto::Tcp)[tcp].waiters.register(STUB_PID);
    }
    take_wake_log();

    crate::devip::ipifc::ctl(ifc, b"remove", &[b"10.0.0.1", b"255.255.255.0"])
        .expect("remove 10.0.0.1");

    {
        let g = stack::enter_stack();
        let ether = g.ethers[0].as_ref().expect("ether core");
        assert_eq!(
            ether.sockets.iter().count(),
            0,
            "ipifc remove must tear down all AcceptPool listening sockets"
        );
    }
    assert!(
        take_wake_log().contains(&STUB_PID),
        "ipifc remove must wake blocked conv waiters via DevipHooks"
    );

    crate::devip::conv::conv_close(Proto::Tcp, tcp);
    crate::devip::ipifc::test_unbind_ether();
    crate::devip::conv::conv_close(Proto::Ipifc, ifc);
}

// ---------------------------------------------------------------------------
// Ownership, permissions, and per-noteid/pid isolation on #I.
// ---------------------------------------------------------------------------

struct IpClose(Option<crate::dat::Chan>);

impl IpClose {
    fn new(c: crate::dat::Chan) -> IpClose {
        IpClose(Some(c))
    }

    fn close(&mut self) {
        if let Some(c) = self.0.take() {
            crate::devip::close(&c);
        }
    }
}

impl Drop for IpClose {
    fn drop(&mut self) {
        self.close();
    }
}

fn stat_strings(c: &crate::dat::Chan) -> (String, String, String) {
    let mut sb = [0u8; 512];
    let n = crate::devip::stat(c, &mut sb).expect("owner pin: stat") as usize;
    let mut p = 41usize;
    let mut strings = Vec::new();
    for _ in 0..4 {
        let len = u16::from_le_bytes([sb[p], sb[p + 1]]) as usize;
        p += 2;
        strings.push(String::from_utf8_lossy(&sb[p..p + len]).into_owned());
        p += len;
    }
    assert_eq!(p, n, "owner pin: the stat record ends after four strings");
    (strings[1].clone(), strings[2].clone(), strings[3].clone())
}

fn listen_chan(root: &crate::dat::Chan, proto: &[u8], id: usize) -> crate::dat::Chan {
    let dir = crate::devip::walk(root, proto).expect("owner pin: proto dir");
    let conv = crate::devip::walk(&dir, id.to_string().as_bytes()).expect("owner pin: conv dir");
    crate::devip::walk(&conv, b"listen").expect("owner pin: listen")
}

#[test]
fn devip_conv_owner_strict_isolation_and_info_reads() {
    use crate::devperm::testing::caller;
    let _serial = fresh_scripted_stack();
    let root = crate::devip::attach(b"").expect("owner pin: attach");
    let proto = crate::devip::walk(&root, b"tcp").expect("owner pin: proto");
    let clone = crate::devip::walk(&proto, b"clone").expect("owner pin: clone");
    let owner = caller(b"glenda", false, 501, 51);
    let sibling = caller(b"glenda", false, 502, 51);
    let other_group = caller(b"glenda", false, 503, 52);
    let bob = caller(b"bob", false, 504, 51);
    let eve = caller(b"eve", true, 505, 99);
    let ctl = crate::devperm::testing::with(owner.clone(), || crate::devip::open(&clone, crate::dat::ORDWR))
        .expect("owner pin: clone open");
    let mut ctl = IpClose::new(ctl);
    let id = ((ctl.0.as_ref().unwrap().qid.path >> 5) & 0xfff) as usize;
    let conv_dir =
        crate::devip::walk(&proto, id.to_string().as_bytes()).expect("owner pin: conv dir");

    for name in [b"ctl".as_slice(), b"data", b"err"] {
        let node = crate::devip::walk(&conv_dir, name).expect("owner pin: node");
        let mode = if name == b"ctl" || name == b"data" { crate::dat::ORDWR } else { crate::dat::OREAD };
        let opened =
            crate::devperm::testing::with(sibling.clone(), || crate::devip::open(&node, mode))
                .expect("owner pin: same noteid sibling open");
        drop(IpClose::new(opened));
        for denied in [&other_group, &bob, &eve] {
            assert_eq!(
                crate::devperm::testing::with(denied.clone(), || crate::devip::open(&node, mode))
                    .err(),
                Some("permission denied"),
                "{} must refuse {}",
                String::from_utf8_lossy(name),
                String::from_utf8_lossy(&denied.user)
            );
        }
    }
    let listen = listen_chan(&root, b"tcp", id);
    for denied in [&other_group, &bob, &eve] {
        assert_eq!(
            crate::devperm::testing::with(denied.clone(), || {
                crate::devip::open(&listen, crate::dat::OREAD)
            })
            .err(),
            Some("permission denied"),
            "listen must refuse {}",
            String::from_utf8_lossy(&denied.user)
        );
    }
    assert_eq!(
        crate::devperm::testing::with(owner.clone(), || {
            crate::devip::open(&listen, crate::dat::OREAD)
        })
        .err(),
        Some("not announced"),
        "the owner reaches the listen state check"
    );
    // Read-only info files stay 0444 for everyone.
    for name in [b"local".as_slice(), b"remote", b"status"] {
        let node = crate::devip::walk(&conv_dir, name).expect("owner pin: info");
        let opened =
            crate::devperm::testing::with(bob.clone(), || crate::devip::open(&node, crate::dat::OREAD))
                .expect("owner pin: info open");
        drop(IpClose::new(opened));
    }
    ctl.close();
}

#[test]
fn devip_conv_pid_compare_when_noteid_is_zero() {
    use crate::devperm::testing::caller;
    let _serial = fresh_scripted_stack();
    let root = crate::devip::attach(b"").expect("owner pin: attach");
    let proto = crate::devip::walk(&root, b"tcp").expect("owner pin: proto");
    let clone = crate::devip::walk(&proto, b"clone").expect("owner pin: clone");
    let owner = caller(b"glenda", false, 600, 0);
    let same = caller(b"glenda", false, 600, 0);
    let other = caller(b"glenda", false, 601, 0);
    let ctl = crate::devperm::testing::with(owner, || crate::devip::open(&clone, crate::dat::ORDWR))
        .expect("owner pin: clone");
    let mut ctl = IpClose::new(ctl);
    let id = ((ctl.0.as_ref().unwrap().qid.path >> 5) & 0xfff) as usize;
    let conv_dir =
        crate::devip::walk(&proto, id.to_string().as_bytes()).expect("owner pin: conv dir");
    let ctl_node = crate::devip::walk(&conv_dir, b"ctl").expect("owner pin: ctl");
    let opened = crate::devperm::testing::with(same, || crate::devip::open(&ctl_node, crate::dat::ORDWR))
        .expect("owner pin: same pid");
    drop(IpClose::new(opened));
    assert_eq!(
        crate::devperm::testing::with(other, || crate::devip::open(&ctl_node, crate::dat::ORDWR))
            .err(),
        Some("permission denied")
    );
    ctl.close();
}

#[test]
fn devip_idle_reopen_reowns_and_close_returns_to_network() {
    use crate::devperm::testing::caller;
    let _serial = fresh_scripted_stack();
    let _devcons = crate::devcons::tests::seam_guard();
    crate::devcons::tests::clear_stub_hostowner();
    let root = crate::devip::attach(b"").expect("owner pin: attach");
    let proto = crate::devip::walk(&root, b"tcp").expect("owner pin: proto");
    let clone = crate::devip::walk(&proto, b"clone").expect("owner pin: clone");
    let alice = caller(b"alice", false, 700, 61);
    let bob = caller(b"bob", false, 701, 62);
    let ctl = crate::devperm::testing::with(alice.clone(), || {
        crate::devip::open(&clone, crate::dat::ORDWR)
    })
    .expect("owner pin: clone");
    let mut ctl = IpClose::new(ctl);
    let id = ((ctl.0.as_ref().unwrap().qid.path >> 5) & 0xfff) as usize;
    let conv_dir =
        crate::devip::walk(&proto, id.to_string().as_bytes()).expect("owner pin: conv dir");
    assert_eq!(
        stat_strings(&conv_dir),
        ("alice".into(), "glenda".into(), "alice".into()),
        "the live conv carries its cloner and the hostowner gid"
    );
    let ctl_node = crate::devip::walk(&conv_dir, b"ctl").expect("owner pin: ctl");
    assert_eq!(
        crate::devperm::testing::with(bob.clone(), || {
            crate::devip::open(&ctl_node, crate::dat::ORDWR)
        })
        .err(),
        Some("permission denied"),
        "a live conv refuses another caller"
    );
    ctl.close();
    assert_eq!(
        stat_strings(&conv_dir),
        ("network".into(), "glenda".into(), "network".into()),
        "close returns the idle conv to network"
    );
    let bob_ctl = crate::devperm::testing::with(bob.clone(), || {
        crate::devip::open(&ctl_node, crate::dat::ORDWR)
    })
    .expect("idle reopen reowns to the opener");
    let mut bob_ctl = IpClose::new(bob_ctl);
    assert_eq!(
        stat_strings(&conv_dir),
        ("bob".into(), "glenda".into(), "bob".into())
    );
    assert_eq!(
        crate::devperm::testing::with(alice.clone(), || {
            crate::devip::open(&ctl_node, crate::dat::ORDWR)
        })
        .err(),
        Some("permission denied"),
        "the idle reowner holds the conv"
    );
    bob_ctl.close();
    let alice_ctl = crate::devperm::testing::with(alice, || {
        crate::devip::open(&ctl_node, crate::dat::ORDWR)
    })
    .expect("a second idle reopen reowns again");
    drop(IpClose::new(alice_ctl));
}

#[test]
fn devip_listen_accept_reaffirms_the_accepting_caller_owner() {
    use crate::devperm::testing::caller;
    let _serial = fresh_scripted_stack();
    set_guest_addr();
    let root = crate::devip::attach(b"").expect("owner pin: attach");
    let proto = crate::devip::walk(&root, b"udp").expect("owner pin: proto");
    let clone = crate::devip::walk(&proto, b"clone").expect("owner pin: clone");
    let announcer = caller(b"glenda", false, 750, 71);
    let accepting = caller(b"glenda", false, 751, 71);
    let other_group = caller(b"glenda", false, 752, 72);
    let ctl = crate::devperm::testing::with(announcer.clone(), || {
        crate::devip::open(&clone, crate::dat::ORDWR)
    })
    .expect("owner pin: udp clone");
    let mut ctl = IpClose::new(ctl);
    let id = ((ctl.0.as_ref().unwrap().qid.path >> 5) & 0xfff) as usize;
    crate::devperm::testing::with(announcer, || {
        crate::devip::write(ctl.0.as_mut().unwrap(), b"announce 7", 0)
    })
    .expect("owner pin: announce");
    let listen = listen_chan(&root, b"udp", id);
    NOTE_PENDING.store(true, Ordering::Relaxed);
    let denied = crate::devperm::testing::with(other_group, || {
        crate::devip::open(&listen, crate::dat::OREAD)
    })
    .err();
    NOTE_PENDING.store(false, Ordering::Relaxed);
    assert_eq!(
        denied,
        Some("permission denied"),
        "a separate note group cannot listen on the announcer"
    );
    set_on_block(|| {
        push_rx(udp4_frame(PEER, GUEST, 5000, 7, b"call"));
        stack::drive_stack();
        NOTE_ON_NEXT_BLOCK.store(true, Ordering::Relaxed);
    });
    let nc = crate::devperm::testing::with(accepting.clone(), || {
        crate::devip::open(&listen, crate::dat::OREAD)
    })
    .expect("owner pin: the same-noteid sibling listens");
    NOTE_ON_NEXT_BLOCK.store(false, Ordering::Relaxed);
    NOTE_PENDING.store(false, Ordering::Relaxed);
    let mut nc = IpClose::new(nc);
    let nid = ((nc.0.as_ref().unwrap().qid.path >> 5) & 0xfff) as usize;
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        let owner = t.table(Proto::Udp)[nid].owner.as_ref().expect("accepted conv owner");
        assert_eq!(owner.user, b"glenda");
        assert_eq!(owner.pid, accepting.pid, "the accepting caller owns the new conv");
        assert_eq!(owner.noteid, accepting.noteid);
        assert_eq!(owner.perm, 0o660);
    }
    nc.close();
    ctl.close();
}

#[test]
fn devip_ndb_and_iproute_require_eve_for_writes_and_truncate() {
    use crate::devperm::testing::caller;
    let _serial = fresh_scripted_stack();
    let alice = caller(b"alice", false, 800, 81);
    let eve = caller(b"eve", true, 801, 82);
    let ndb = top_file_chan(crate::devip::QNDB);
    let mut eve_ndb = crate::devperm::testing::with(eve.clone(), || {
        crate::devip::open(&ndb, crate::dat::OWRITE | crate::dat::OTRUNC)
    })
    .expect("eve truncates ndb");
    crate::devperm::testing::with(eve.clone(), || {
        crate::devip::write(&mut eve_ndb, b"keep", 0)
    })
    .expect("eve writes ndb");
    assert_eq!(
        crate::devperm::testing::with(alice.clone(), || {
            crate::devip::open(&ndb, crate::dat::OWRITE | crate::dat::OTRUNC)
        })
        .err(),
        Some("permission denied"),
        "a non-eve OWRITE|OTRUNC open is refused"
    );
    let mut alice_ndb = crate::devperm::testing::with(alice.clone(), || {
        crate::devip::open(&ndb, crate::dat::OWRITE)
    })
    .expect("non-eve open without truncate");
    assert_eq!(
        crate::devperm::testing::with(alice.clone(), || {
            crate::devip::write(&mut alice_ndb, b"bad", 0)
        })
        .err(),
        Some("permission denied"),
        "a non-eve ndb write is refused"
    );
    let mut buf = [0u8; 16];
    let n = crate::devip::read(&mut eve_ndb, &mut buf, 0).expect("ndb read") as usize;
    assert_eq!(&buf[..n], b"keep", "the refused truncate left the buffer");

    crate::devip::route::ctl(b"flush").expect("route flush");
    let route = top_file_chan(crate::devip::QIPROUTE);
    let mut route_chan = crate::devperm::testing::with(alice.clone(), || {
        crate::devip::open(&route, crate::dat::ORDWR)
    })
    .expect("non-eve opens iproute");
    assert_eq!(
        crate::devperm::testing::with(alice, || {
            crate::devip::write(&mut route_chan, b"add 10.9.0.0 255.255.0.0 10.9.0.2", 0)
        })
        .err(),
        Some("permission denied")
    );
    assert!(crate::devip::route::content().is_empty(), "the refused route write landed nothing");
    crate::devperm::testing::with(eve, || {
        crate::devip::write(&mut route_chan, b"add 10.9.0.0 255.255.0.0 10.9.0.2", 0)
    })
    .expect("eve route write");
    assert!(!crate::devip::route::content().is_empty());
    crate::devip::route::ctl(b"flush").expect("route cleanup");
}

#[test]
fn devip_ipifc_ctl_writes_require_eve() {
    use crate::devperm::testing::caller;
    let _serial = fresh_scripted_stack();
    let root = crate::devip::attach(b"").expect("owner pin: attach");
    let alice = caller(b"alice", false, 900, 91);
    let eve = caller(b"eve", true, 901, 92);
    let id = crate::devperm::testing::with(alice.clone(), || {
        crate::devip::conv::conv_alloc(Proto::Ipifc)
    })
    .expect("owner pin: ipifc clone alloc");
    let _guard = ConvGuard(Proto::Ipifc, id);
    let q = crate::devip::qid(Proto::Ipifc.index(), id as u64, crate::devip::QCTL);
    let mut ctl = crate::dat::Chan::new(
        crate::dat::DEV_IP,
        crate::dat::Qid { path: q, vers: 0, typ: crate::dat::QTFILE },
        crate::dat::ORDWR,
    );
    assert_eq!(
        crate::devperm::testing::with(alice.clone(), || {
            crate::devip::write(&mut ctl, b"iprouting", 0)
        })
        .err(),
        Some("permission denied"),
        "a non-eve ipifc ctl write is refused"
    );
    crate::devperm::testing::with(eve, || {
        crate::devip::write(&mut ctl, b"iprouting", 0)
    })
    .expect("eve ipifc ctl write");

    let tcp = crate::devip::walk(&root, b"tcp").expect("owner pin: tcp");
    let tcp_clone = crate::devip::walk(&tcp, b"clone").expect("owner pin: tcp clone");
    let mut tcp_ctl = IpClose::new(
        crate::devperm::testing::with(alice.clone(), || {
            crate::devip::open(&tcp_clone, crate::dat::ORDWR)
        })
        .expect("owner pin: tcp clone open"),
    );
    crate::devperm::testing::with(alice, || {
        crate::devip::write(tcp_ctl.0.as_mut().unwrap(), b"maxfragsize 1400", 0)
    })
    .expect("non-eve tcp ctl writes stay allowed");
    tcp_ctl.close();
}

#[test]
fn devip_principal_net_and_net_admin_capabilities_gate_actions() {
    use crate::devperm::testing::caller;
    use crate::principal::test_support::with as with_caps;
    let _serial = fresh_scripted_stack();
    let root = crate::devip::attach(b"").expect("rbac pin: attach");
    let tcp = crate::devip::walk(&root, b"tcp").expect("rbac pin: tcp");
    let tcp_clone = crate::devip::walk(&tcp, b"clone").expect("rbac pin: tcp clone");
    let ipifc = crate::devip::walk(&root, b"ipifc").expect("rbac pin: ipifc");
    let ipifc_clone = crate::devip::walk(&ipifc, b"clone").expect("rbac pin: ipifc clone");
    let ndb = top_file_chan(crate::devip::QNDB);
    let route = top_file_chan(crate::devip::QIPROUTE);
    let admin = caller(b"alice", false, 1201, 101);
    let plain = caller(b"alice", false, 1202, 102);
    let eve = caller(b"eve", true, 1203, 103);
    let unbound = caller(b"bob", false, 1204, 104);

    with_caps(1201, &["net_admin"], || {
        let mut ndb_chan = crate::devperm::testing::with(admin.clone(), || {
            crate::devip::open(&ndb, crate::dat::OWRITE | crate::dat::OTRUNC)
        })
        .expect("net_admin truncates ndb");
        crate::devperm::testing::with(admin.clone(), || {
            crate::devip::write(&mut ndb_chan, b"rbac", 0)
        })
        .expect("net_admin writes ndb");
        assert_eq!(
            crate::devip::read(&mut ndb_chan, &mut [0u8; 8], 0),
            Ok(4)
        );
        crate::devip::route::ctl(b"flush").expect("route flush");
        let mut route_chan = crate::devperm::testing::with(admin.clone(), || {
            crate::devip::open(&route, crate::dat::ORDWR)
        })
        .expect("net_admin opens iproute");
        crate::devperm::testing::with(admin.clone(), || {
            crate::devip::write(&mut route_chan, b"add 10.8.0.0 255.255.0.0 10.8.0.2", 0)
        })
        .expect("net_admin writes iproute");
        assert!(!crate::devip::route::content().is_empty());
        let mut ctl = IpClose::new(
            crate::devperm::testing::with(admin.clone(), || {
                crate::devip::open(&ipifc_clone, crate::dat::ORDWR)
            })
            .expect("net_admin clones ipifc"),
        );
        crate::devperm::testing::with(admin, || {
            crate::devip::write(ctl.0.as_mut().unwrap(), b"iprouting", 0)
        })
        .expect("net_admin writes ipifc ctl");
        ctl.close();
        crate::devip::route::ctl(b"flush").expect("route cleanup");
    });

    with_caps(1202, &["net"], || {
        let mut ndb_chan = crate::devperm::testing::with(plain.clone(), || {
            crate::devip::open(&ndb, crate::dat::OWRITE)
        })
        .expect("OWRITE open without OTRUNC carries no admin gate");
        assert_eq!(
            crate::devperm::testing::with(plain.clone(), || {
                crate::devip::write(&mut ndb_chan, b"no", 0)
            })
            .err(),
            Some("permission denied"),
            "a bound session without net_admin cannot write ndb"
        );
        assert_eq!(
            crate::devperm::testing::with(plain.clone(), || {
                crate::devip::open(&ndb, crate::dat::OWRITE | crate::dat::OTRUNC)
            })
            .err(),
            Some("permission denied"),
            "a bound session without net_admin cannot truncate ndb"
        );
        assert_eq!(
            crate::devperm::testing::with(plain.clone(), || {
                crate::devip::open(&ipifc_clone, crate::dat::ORDWR)
            })
            .err(),
            Some("permission denied"),
            "ipifc clone stays admin-gated"
        );
        let mut tcp_ctl = IpClose::new(
            crate::devperm::testing::with(plain.clone(), || {
                crate::devip::open(&tcp_clone, crate::dat::ORDWR)
            })
            .expect("the net capability permits a tcp clone"),
        );
        tcp_ctl.close();
        let mut route_chan = crate::devperm::testing::with(plain.clone(), || {
            crate::devip::open(&route, crate::dat::ORDWR)
        })
        .expect("open iproute");
        assert_eq!(
            crate::devperm::testing::with(plain.clone(), || {
                crate::devip::write(&mut route_chan, b"add 10.7.0.0 255.255.0.0 10.7.0.2", 0)
            })
            .err(),
            Some("permission denied"),
            "a bound session without net_admin cannot write iproute"
        );
    });

    with_caps(1202, &[], || {
        assert_eq!(
            crate::devperm::testing::with(plain.clone(), || {
                crate::devip::open(&tcp_clone, crate::dat::ORDWR)
            })
            .err(),
            Some("permission denied"),
            "a bound session without net cannot clone tcp"
        );
    });
    let mut unbound_tcp = IpClose::new(
        crate::devperm::testing::with(unbound, || {
            crate::devip::open(&tcp_clone, crate::dat::ORDWR)
        })
        .expect("unbound callers keep the existing clone path"),
    );
    unbound_tcp.close();
    let mut single_tcp = IpClose::new(
        crate::devip::open(&tcp_clone, crate::dat::ORDWR)
            .expect("single-user fallback keeps the clone path"),
    );
    single_tcp.close();
    let mut single_ifc = IpClose::new(
        crate::devip::open(&ipifc_clone, crate::dat::ORDWR)
            .expect("single-user fallback keeps the ipifc clone path"),
    );
    single_ifc.close();

    with_caps(1203, &[], || {
        let mut tcp_ctl = IpClose::new(
            crate::devperm::testing::with(eve.clone(), || {
                crate::devip::open(&tcp_clone, crate::dat::ORDWR)
            })
            .expect("eve bypasses the net capability"),
        );
        tcp_ctl.close();
        let mut ipifc_ctl = IpClose::new(
            crate::devperm::testing::with(eve.clone(), || {
                crate::devip::open(&ipifc_clone, crate::dat::ORDWR)
            })
            .expect("eve bypasses the admin clone gate"),
        );
        crate::devperm::testing::with(eve.clone(), || {
            let mut ndb_chan = crate::devip::open(&ndb, crate::dat::OWRITE | crate::dat::OTRUNC)
                .expect("eve truncates ndb");
            crate::devip::write(&mut ndb_chan, b"eve", 0).expect("eve writes ndb");
        });
        ipifc_ctl.close();
    });
}

#[test]
fn failed_announce_and_two_arg_connect_rollback_conv_state_to_idle() {
    let _serial = fresh_scripted_stack();

    let held = crate::devip::conv::conv_alloc(Proto::Tcp).expect("held listener");
    crate::devip::proto::ctl_write(Proto::Tcp, held, b"announce *!9090").expect("announce 9090");

    // Failed `announce` (port already in use) must roll ConvState::Announcing back to Idle.
    let retry_ann = crate::devip::conv::conv_alloc(Proto::Tcp).expect("second listener");
    assert!(
        crate::devip::proto::ctl_write(Proto::Tcp, retry_ann, b"announce *!9090").is_err(),
        "duplicate port announce must fail"
    );
    crate::devip::proto::ctl_write(Proto::Tcp, retry_ann, b"announce *!9091")
        .expect("conv must return to Idle after failed announce so retry succeeds");

    // Failed 2-arg `connect <remote> <taken_lport>` fails in `set_laddrport` and must
    // roll ConvState::Connecting back to Idle rather than wedging in `connection in use`.
    let dialer = crate::devip::conv::conv_alloc(Proto::Tcp).expect("dialer");
    assert!(
        crate::devip::proto::ctl_write(Proto::Tcp, dialer, b"connect 127.0.0.1!9090 9090").is_err(),
        "2-arg connect with taken local port must fail"
    );
    crate::devip::proto::ctl_write(Proto::Tcp, dialer, b"announce *!9092")
        .expect("conv must return to Idle after failed 2-arg connect");

    crate::devip::conv::conv_close(Proto::Tcp, dialer);
    crate::devip::conv::conv_close(Proto::Tcp, retry_ann);
    crate::devip::conv::conv_close(Proto::Tcp, held);
}

// ---------------------------------------------------------------------------
// Multi-NIC: indexed bind paths, per-interface state, routing, ARP/ND and
// wildcard announce across simultaneously bound interfaces.
// ---------------------------------------------------------------------------

const NIC0_MAC: [u8; 6] = GUEST_MAC;
const NIC1_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x35, 0x56];
const NIC0_IP: Ipv4Address = Ipv4Address::new(10, 0, 0, 10);
const NIC1_IP: Ipv4Address = Ipv4Address::new(10, 0, 1, 20);

fn install_scripted_pair(slaac: bool) {
    let mk = |index: usize, mac: [u8; 6]| {
        let dev = crate::devip::phyadapt::ScriptedEtherDev::new_if(index, mac);
        if slaac {
            StackCore::new_scripted_ether_slaac(dev)
        } else {
            StackCore::new_scripted_ether(dev)
        }
    };
    stack::install_test_ether_at(0, mk(0, NIC0_MAC));
    stack::install_test_ether_at(1, mk(1, NIC1_MAC));
}

fn join_and_bind_pair() -> (usize, usize) {
    use crate::devip::{conv, ipifc};
    let id0 = conv::conv_alloc(Proto::Ipifc).expect("pin (pair): ifc0");
    let id1 = conv::conv_alloc(Proto::Ipifc).expect("pin (pair): ifc1");
    ipifc::test_bind_ether_if(id0, 0);
    ipifc::test_bind_ether_if(id1, 1);
    (id0, id1)
}

fn leave_and_unbind_pair(id0: usize, id1: usize) {
    use crate::devip::{conv, ipifc};
    let _ = ipifc::ctl(id0, b"unbind", &[]);
    let _ = ipifc::ctl(id1, b"unbind", &[]);
    conv::conv_close(Proto::Ipifc, id0);
    conv::conv_close(Proto::Ipifc, id1);
}

fn push_eth_rx(index: usize, seq: u64, frame: Vec<u8>) {
    {
        let mut g = stack::enter_stack();
        let core = g.ethers[index].as_mut().expect("pin: ether core");
        match &mut core.dev {
            crate::devip::phyadapt::StackDev::ScriptedEther(dev) => dev.push_rx(seq, frame),
            _ => panic!("pin: not a scripted ether core"),
        }
    }
    stack::drive_stack();
}

fn eth_tx_log(index: usize) -> Vec<Vec<u8>> {
    let g = stack::enter_stack();
    let core = g.ethers[index].as_ref().expect("pin: ether core");
    match &core.dev {
        crate::devip::phyadapt::StackDev::ScriptedEther(dev) => dev.tx_log.clone(),
        _ => panic!("pin: not a scripted ether core"),
    }
}

fn eth_wrap(dst: [u8; 6], src: [u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    use smoltcp::wire::{EthernetAddress, EthernetFrame, EthernetProtocol, EthernetRepr};
    let mut frame = alloc_vec(14 + payload.len());
    {
        let mut ef = EthernetFrame::new_unchecked(&mut frame[..]);
        let proto = match ethertype {
            0x0800 => EthernetProtocol::Ipv4,
            0x0806 => EthernetProtocol::Arp,
            0x86dd => EthernetProtocol::Ipv6,
            _ => panic!("pin: ethertype"),
        };
        EthernetRepr {
            src_addr: EthernetAddress(src),
            dst_addr: EthernetAddress(dst),
            ethertype: proto,
        }
        .emit(&mut ef);
    }
    frame[14..].copy_from_slice(payload);
    frame
}

fn eth_arp_reply(dst: [u8; 6], sha: [u8; 6], spa: Ipv4Address, tpa: Ipv4Address) -> Vec<u8> {
    use smoltcp::wire::{
        ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
        EthernetRepr,
    };
    let repr = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: EthernetAddress(sha),
        source_protocol_addr: spa,
        target_hardware_addr: EthernetAddress(dst),
        target_protocol_addr: tpa,
    };
    let mut frame = alloc_vec(14 + 28);
    {
        let mut ef = EthernetFrame::new_unchecked(&mut frame[..]);
        EthernetRepr {
            src_addr: EthernetAddress(sha),
            dst_addr: EthernetAddress(dst),
            ethertype: EthernetProtocol::Arp,
        }
        .emit(&mut ef);
        let mut pkt = ArpPacket::new_unchecked(ef.payload_mut());
        repr.emit(&mut pkt);
    }
    frame
}

fn eth_udp4(
    dst_mac: [u8; 6],
    src_mac: [u8; 6],
    src: Ipv4Address,
    dst: Ipv4Address,
    sport: u16,
    dport: u16,
    payload: &[u8],
) -> Vec<u8> {
    eth_wrap(dst_mac, src_mac, 0x0800, &udp4_frame(src, dst, sport, dport, payload))
}

fn conv_sel(p: Proto, id: usize) -> stack::CoreSel {
    let node = crate::mcslock::LockNode::new();
    let t = crate::devip::conv::TABLES.lock(&node);
    t.table(p)[id].sel
}

fn eth_ra_frame(
    dst_mac: [u8; 6],
    src_mac: [u8; 6],
    router: smoltcp::wire::Ipv6Address,
    prefix: smoltcp::wire::Ipv6Address,
) -> Vec<u8> {
    use smoltcp::wire::{
        Icmpv6Packet, Icmpv6Repr, Ipv6Packet, Ipv6Repr, NdiscPrefixInfoFlags,
        NdiscPrefixInformation, NdiscRepr, NdiscRouterFlags,
    };
    let prefix_info = NdiscPrefixInformation {
        prefix_len: 64,
        flags: NdiscPrefixInfoFlags::ADDRCONF,
        valid_lifetime: smoltcp::time::Duration::from_secs(600),
        preferred_lifetime: smoltcp::time::Duration::from_secs(300),
        prefix,
    };
    let nd = NdiscRepr::RouterAdvert {
        hop_limit: 64,
        flags: NdiscRouterFlags::empty(),
        router_lifetime: smoltcp::time::Duration::from_secs(1800),
        reachable_time: smoltcp::time::Duration::ZERO,
        retrans_time: smoltcp::time::Duration::ZERO,
        lladdr: None,
        mtu: None,
        prefix_info: Some(prefix_info),
    };
    let repr = Icmpv6Repr::Ndisc(nd);
    let dst = smoltcp::wire::Ipv6Address::new(0xff02, 0, 0, 0, 0, 0, 0, 1);
    let mut ip = alloc_vec(40 + repr.buffer_len());
    {
        let mut pkt = Ipv6Packet::new_unchecked(&mut ip);
        Ipv6Repr {
            src_addr: router,
            dst_addr: dst,
            next_header: IpProtocol::Icmpv6,
            payload_len: repr.buffer_len(),
            hop_limit: 255,
        }
        .emit(&mut pkt);
    }
    {
        let mut pkt = Icmpv6Packet::new_unchecked(&mut ip[40..]);
        repr.emit(&router, &dst, &mut pkt, &ChecksumCapabilities::default());
    }
    eth_wrap(dst_mac, src_mac, 0x86dd, &ip)
}

#[test]
fn ether_bind_paths_validate_indexed_forms() {
    use crate::devip::medium::{parse_ether_path, resolve_bind, BindTarget, MediumKind};
    assert_eq!(parse_ether_path(None).unwrap(), 0);
    for (path, idx) in [
        (&b"#l0"[..], 0),
        (&b"/net/ether0"[..], 0),
        (&b"ether0"[..], 0),
        (&b"#l1"[..], 1),
        (&b"/net/ether2"[..], 2),
        (&b"ether3"[..], 3),
    ] {
        assert_eq!(parse_ether_path(Some(path)).unwrap(), idx, "path {:?}", String::from_utf8_lossy(path));
    }
    for bad in [
        &b"#l"[..],
        &b"#l4"[..],
        &b"#l01"[..],
        &b"/net/ether"[..],
        &b"/net/ether4"[..],
        &b"/net/ether01"[..],
        &b"ether4"[..],
        &b"ether01"[..],
        &b"/dev/ether0"[..],
        &b"bogus"[..],
    ] {
        assert_eq!(
            parse_ether_path(Some(bad)).err().as_deref(),
            Some("unknown interface type"),
            "bad path {:?}",
            String::from_utf8_lossy(bad)
        );
    }
    assert_eq!(parse_ether_path(None).unwrap(), 0);
    assert!(matches!(resolve_bind(MediumKind::Loopback, None), Ok(BindTarget::Loopback)));
    assert!(matches!(resolve_bind(MediumKind::Ether, Some(b"ether1")), Ok(BindTarget::Ether(1))));
    // The bind verb rejects a bad path before touching the driver seam.
    let _serial = fresh_scripted_stack();
    let id = crate::devip::conv::conv_alloc(Proto::Ipifc).expect("pin (path): ifc conv");
    let e = crate::devip::ipifc::ctl(id, b"bind", &[b"ether", b"/net/ether9"])
        .expect_err("pin (path): bad ether path");
    assert_eq!(e, "unknown interface type");
    crate::devip::conv::conv_close(Proto::Ipifc, id);
}

#[test]
fn two_bound_nics_have_isolated_state_and_unbind_only_one() {
    use crate::devip::{arp, conv, ipifc, route};
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    route::ctl(b"flush").expect("pin (pair): flush routes");
    install_scripted_pair(false);
    let (id0, id1) = join_and_bind_pair();
    assert!(stack::ether_bound(), "any ether bound");
    assert!(stack::ether_bound_if(0) && stack::ether_bound_if(1));

    // Device names and per-interface addresses/lifcs.
    let st0 = String::from_utf8_lossy(&ipifc::status(id0)).into_owned();
    let st1 = String::from_utf8_lossy(&ipifc::status(id1)).into_owned();
    assert!(st0.contains("device ether0 "), "{st0:?}");
    assert!(st1.contains("device ether1 "), "{st1:?}");
    ipifc::ctl(id0, b"add", &[b"10.0.0.10", b"255.255.255.0"]).expect("pin (pair): add0");
    ipifc::ctl(id1, b"add", &[b"10.0.1.20", b"255.255.255.0"]).expect("pin (pair): add1");
    let st0 = String::from_utf8_lossy(&ipifc::status(id0)).into_owned();
    let st1 = String::from_utf8_lossy(&ipifc::status(id1)).into_owned();
    assert!(st0.contains("10.0.0.10"), "{st0:?}");
    assert!(!st0.contains("10.0.1.20"));
    assert!(st1.contains("10.0.1.20"), "{st1:?}");
    assert!(!st1.contains("10.0.0.10"));
    // Per-interface link-local lifcs derive from each MAC.
    let ll0 = stack::link_local_addr(NIC0_MAC);
    let ll1 = stack::link_local_addr(NIC1_MAC);
    assert_ne!(ll0, ll1);
    let ll0_text = String::from_utf8_lossy(&crate::devip::format_ip(&ll0)).into_owned();
    let ll1_text = String::from_utf8_lossy(&crate::devip::format_ip(&ll1)).into_owned();
    assert!(st0.contains(&ll0_text), "{st0:?}");
    assert!(st1.contains(&ll1_text), "{st1:?}");
    {
        let g = stack::enter_stack();
        let c0 = g.ethers[0].as_ref().unwrap();
        let c1 = g.ethers[1].as_ref().unwrap();
        assert_eq!(c0.dev.mac(), Some(NIC0_MAC));
        assert_eq!(c1.dev.mac(), Some(NIC1_MAC));
        assert!(c0.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == NIC0_IP.octets())));
        assert!(!c0.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == NIC1_IP.octets())));
        assert!(c1.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == NIC1_IP.octets())));
        assert!(!c1.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == NIC0_IP.octets())));
    }
    // Routes carry interface indices.
    let target0 = mapped(Ipv4Address::new(10, 0, 0, 5));
    let target1 = mapped(Ipv4Address::new(10, 0, 1, 5));
    assert_eq!(route::lookup(&target0).unwrap().ifindex, Some(0));
    assert_eq!(route::lookup(&target1).unwrap().ifindex, Some(1));
    assert_eq!(stack::enter_stack().demux(&target0), stack::CoreSel::Ether(0));
    assert_eq!(stack::enter_stack().demux(&target1), stack::CoreSel::Ether(1));

    // Per-interface ARP/ND snoop entries with deterministic media names.
    let gw = Ipv4Address::new(10, 0, 1, 1);
    let gw16 = mapped(gw);
    push_eth_rx(
        0,
        1,
        eth_arp_reply(NIC0_MAC, [0xaa, 0, 0, 0, 0, 0], gw, NIC0_IP),
    );
    push_eth_rx(
        1,
        2,
        eth_arp_reply(NIC1_MAC, [0xbb, 0, 0, 0, 0, 1], gw, NIC1_IP),
    );
    assert_eq!(arp::test_lookup_if(0, &gw16), Some(([0xaa, 0, 0, 0, 0, 0], true)));
    assert_eq!(arp::test_lookup_if(1, &gw16), Some(([0xbb, 0, 0, 0, 0, 1], true)));
    {
        let mut chan = crate::dat::Chan::new(
            crate::dat::DEV_IP,
            crate::dat::Qid { path: crate::devip::qid(0, 0, crate::devip::QARP), vers: 0, typ: 0 },
            0,
        );
        let mut buf = alloc_vec(90 * 4);
        let n = arp::read(&mut chan, &mut buf, 0).expect("pin (pair): arp read") as usize;
        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        assert!(text.contains("ether0"), "{text:?}");
        assert!(text.contains("ether1"), "{text:?}");
    }

    // One conv on each core; unbinding ether0 orphans only ether0's conv.
    let u0 = conv::conv_alloc(Proto::Udp).expect("pin (pair): udp0");
    let u1 = conv::conv_alloc(Proto::Udp).expect("pin (pair): udp1");
    crate::devip::proto::ctl_write(Proto::Udp, u0, b"connect 10.0.0.2!7000 10.0.0.10!7000")
        .expect("pin (pair): udp0 connect");
    crate::devip::proto::ctl_write(Proto::Udp, u1, b"connect 10.0.1.2!7000 10.0.1.20!7000")
        .expect("pin (pair): udp1 connect");
    assert_eq!(conv_sel(Proto::Udp, u0), stack::CoreSel::Ether(0));
    assert_eq!(conv_sel(Proto::Udp, u1), stack::CoreSel::Ether(1));
    ipifc::ctl(id0, b"unbind", &[]).expect("pin (pair): unbind0");
    assert!(!stack::ether_bound_if(0));
    assert!(stack::ether_bound_if(1));
    {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        let c0 = &t.table(Proto::Udp)[u0];
        let c1 = &t.table(Proto::Udp)[u1];
        assert!(c0.sock.is_none() && c0.hangup.is_some(), "ether0 conv orphaned");
        assert!(c1.sock.is_some() && c1.hangup.is_none(), "ether1 conv untouched");
    }
    assert!(arp::test_lookup_if(0, &gw16).is_none(), "ether0 neighbor view flushed on unbind");
    assert_eq!(arp::test_lookup_if(1, &gw16), Some(([0xbb, 0, 0, 0, 0, 1], true)));
    assert!(route::lookup(&target0).is_none(), "ether0 interface routes removed");
    assert_eq!(route::lookup(&target1).unwrap().ifindex, Some(1));

    conv::conv_close(Proto::Udp, u0);
    conv::conv_close(Proto::Udp, u1);
    ipifc::ctl(id1, b"unbind", &[]).expect("pin (pair): unbind1");
    conv::conv_close(Proto::Ipifc, id0);
    conv::conv_close(Proto::Ipifc, id1);
    assert!(!stack::ether_bound());
}

#[test]
fn simultaneous_default_routes_precede_deterministically_and_use_prefer() {
    use crate::devip::{conv, ipifc, route};
    use smoltcp::wire::IpAddress as SAddr;
    let _serial = fresh_scripted_stack();
    route::ctl(b"flush").expect("pin (routes): flush");
    install_scripted_pair(false);
    let (id0, id1) = join_and_bind_pair();
    ipifc::ctl(id0, b"add", &[b"10.0.0.10", b"255.255.255.0"]).expect("pin (routes): add0");
    ipifc::ctl(id1, b"add", &[b"10.0.1.20", b"255.255.255.0"]).expect("pin (routes): add1");

    route::ctl(b"add 0.0.0.0 0.0.0.0 10.0.0.1").expect("pin (routes): default0");
    route::ctl(b"add 0.0.0.0 0.0.0.0 10.0.1.1").expect("pin (routes): default1");
    let ext = mapped(Ipv4Address::new(203, 0, 113, 7));
    let r0 = route::lookup(&ext).expect("pin (routes): lookup default");
    assert_eq!(r0.ifindex, Some(0), "lower interface index wins tie");
    assert_eq!(r0.nexthop, mapped(Ipv4Address::new(10, 0, 0, 1)));
    {
        let g = stack::enter_stack();
        let c0 = g.ethers[0].as_ref().unwrap();
        let c1 = g.ethers[1].as_ref().unwrap();
        assert_eq!(c0.iface.routes().get_default_ipv4_route().unwrap().via_router, SAddr::Ipv4(Ipv4Address::new(10, 0, 0, 1)));
        assert_eq!(c1.iface.routes().get_default_ipv4_route().unwrap().via_router, SAddr::Ipv4(Ipv4Address::new(10, 0, 1, 1)));
    }
    // Both defaults coexist in the read format; ifc column stays "-".
    let text = String::from_utf8(route::content()).expect("pin (routes): utf8");
    let defaults: Vec<&str> = text.lines().filter(|l| l.starts_with("0.0.0.0")).collect();
    assert_eq!(defaults.len(), 2, "two per-interface defaults survive: {text:?}");
    for (line, gw, conv) in [
        (defaults[0], "10.0.0.1", id0.to_string()),
        (defaults[1], "10.0.1.1", id1.to_string()),
    ] {
        let fields: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(fields.len(), 6, "route columns parse as target mask nexthop flags tag ifc: {line:?}");
        assert_eq!(fields[2], gw, "{line:?}");
        assert_eq!(fields[5], conv, "ifc column maps to owning ipifc conv: {line:?}");
    }

    route::ctl(b"prefer ether1").expect("pin (routes): prefer ether1");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(1));
    route::ctl(b"prefer ether0 ether1").expect("pin (routes): prefer list");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(0));
    assert_eq!(route::ctl(b"prefer ether9").err().as_deref(), Some("bad arg in system call"));
    route::ctl(b"prefer").expect("pin (routes): clear prefer");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(0));

    // A bare two-field remove drops only the least-preferred matching
    // default (ether1), preserving the higher-priority ether0 default.
    route::ctl(b"remove 0.0.0.0 0.0.0.0").expect("pin (routes): bare remove");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(0));
    {
        let g = stack::enter_stack();
        assert!(g.ethers[0].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_some());
        assert!(g.ethers[1].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_none());
    }
    route::ctl(b"add 0.0.0.0 0.0.0.0 10.0.1.1").expect("pin (routes): re-add default1");
    // Removing by old gateway (DHCP lifecycle form) removes only that route.
    route::ctl(b"remove 0.0.0.0 0.0.0.0 10.0.1.1").expect("pin (routes): remove by gateway");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(0));
    {
        let g = stack::enter_stack();
        assert!(g.ethers[0].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_some());
        assert!(g.ethers[1].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_none());
    }
    route::ctl(b"add 0.0.0.0 0.0.0.0 10.0.1.1").expect("pin (routes): re-add default1 again");

    // Removing one interface's default falls back to the other.
    route::ctl(b"remove 0.0.0.0 0.0.0.0 ether0").expect("pin (routes): remove default0");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(1));
    {
        let g = stack::enter_stack();
        assert!(g.ethers[0].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_none());
        assert!(g.ethers[1].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_some());
    }
    // Explicit interface syntax can install a default too, and removing it
    // leaves the remaining route.
    route::ctl(b"add 0.0.0.0 0.0.0.0 203.0.113.254 ether0").expect("pin (routes): explicit iface default");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(0));
    route::ctl(b"remove 0.0.0.0 0.0.0.0 ether0").expect("pin (routes): remove explicit");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(1));
    // Flush removes defaults but keeps interface routes.
    route::ctl(b"flush").expect("pin (routes): flush");
    assert!(route::lookup(&ext).is_none());
    assert_eq!(route::lookup(&mapped(Ipv4Address::new(10, 0, 1, 5))).unwrap().ifindex, Some(1));
    {
        let g = stack::enter_stack();
        assert!(g.ethers[1].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_none());
    }

    leave_and_unbind_pair(id0, id1);

    // Wireless-only interface: a default on ether1 installs and selects it.
    let _ = route::ctl(b"flush");
    stack::install_test_ether_at(
        1,
        StackCore::new_scripted_ether(crate::devip::phyadapt::ScriptedEtherDev::new_if(1, NIC1_MAC)),
    );
    let id = conv::conv_alloc(Proto::Ipifc).expect("pin (routes): single ether1 ifc");
    ipifc::test_bind_ether_if(id, 1);
    ipifc::ctl(id, b"add", &[b"10.0.1.20", b"255.255.255.0"]).expect("pin (routes): single add1");
    route::ctl(b"add 0.0.0.0 0.0.0.0 10.0.1.1").expect("pin (routes): single default1");
    assert_eq!(route::lookup(&ext).unwrap().ifindex, Some(1));
    {
        let g = stack::enter_stack();
        assert!(g.ethers[0].is_none());
        assert!(g.ethers[1].as_ref().unwrap().iface.routes().get_default_ipv4_route().is_some());
    }
    assert_eq!(stack::enter_stack().demux(&ext), stack::CoreSel::Ether(1));
    route::ctl(b"flush").expect("pin (routes): cleanup flush");
    ipifc::ctl(id, b"unbind", &[]).expect("pin (routes): unbind single");
    conv::conv_close(Proto::Ipifc, id);
}

#[test]
fn scoped_udp_dhcp_clients_share_port_68_across_nics() {
    use crate::devip::{arp, conv, ipifc, proto, route};
    let _serial = fresh_scripted_stack();
    arp::test_flush();
    route::ctl(b"flush").expect("pin (dhcp-scope): flush routes");
    install_scripted_pair(false);
    let (id0, id1) = join_and_bind_pair();
    ipifc::ctl(id0, b"add", &[b"10.0.0.10", b"255.255.255.0"])
        .expect("pin (dhcp-scope): configure wired IPv4");
    ipifc::ctl(id1, b"add", &[b"::", b"::"])
        .expect("pin (dhcp-scope): wireless DHCP preconfig");

    let dhcp0 = conv::conv_alloc(Proto::Udp).expect("pin (dhcp-scope): wired conv");
    proto::ctl_write(Proto::Udp, dhcp0, b"interface ether0")
        .expect("pin (dhcp-scope): scope wired conv");
    proto::ctl_write(Proto::Udp, dhcp0, b"announce *!68")
        .expect("pin (dhcp-scope): wired port 68");
    proto::ctl_write(Proto::Udp, dhcp0, b"headers").expect("pin (dhcp-scope): wired headers");

    let dhcp1 = conv::conv_alloc(Proto::Udp).expect("pin (dhcp-scope): wireless conv");
    proto::ctl_write(Proto::Udp, dhcp1, b"interface ether1")
        .expect("pin (dhcp-scope): scope wireless conv");
    proto::ctl_write(Proto::Udp, dhcp1, b"announce *!68")
        .expect("pin (dhcp-scope): wireless port 68 on a distinct NIC");
    proto::ctl_write(Proto::Udp, dhcp1, b"headers").expect("pin (dhcp-scope): wireless headers");

    let duplicate = conv::conv_alloc(Proto::Udp).expect("pin (dhcp-scope): duplicate conv");
    proto::ctl_write(Proto::Udp, duplicate, b"interface ether1")
        .expect("pin (dhcp-scope): scope duplicate conv");
    assert!(
        proto::ctl_write(Proto::Udp, duplicate, b"announce *!68").is_err(),
        "the same NIC must still reject a duplicate port-68 announcement"
    );
    let wildcard = conv::conv_alloc(Proto::Udp).expect("pin (dhcp-scope): wildcard conv");
    assert!(
        proto::ctl_write(Proto::Udp, wildcard, b"announce *!68").is_err(),
        "a wildcard announcement overlaps both scoped DHCP sockets"
    );

    let peer_mac0 = [0x02, 0x00, 0x00, 0x00, 0x00, 0x50];
    let peer_mac1 = [0x02, 0x00, 0x00, 0x00, 0x00, 0x51];
    let peer_ip0 = Ipv4Address::new(10, 0, 0, 1);
    let peer_ip1 = Ipv4Address::new(10, 0, 1, 1);
    let mut discover = alloc_vec(52);
    discover[0..16].copy_from_slice(&mapped(Ipv4Address::BROADCAST));
    discover[48..50].copy_from_slice(&67u16.to_be_bytes());
    discover[50..52].copy_from_slice(&68u16.to_be_bytes());
    discover.extend_from_slice(b"discover");
    let base0 = eth_tx_log(0).len();
    let base1 = eth_tx_log(1).len();
    proto::udp_write_data(dhcp1, &discover).expect("pin (dhcp-scope): wireless discovery write");
    stack::drive_stack();
    assert_eq!(eth_tx_log(0).len(), base0, "wireless DHCP must not transmit on ether0");
    let log1 = eth_tx_log(1);
    let frame = log1[base1..]
        .iter()
        .rev()
        .find(|frame| frame.len() >= 14 && frame[12..14] == [0x08, 0x00])
        .expect("pin (dhcp-scope): discovery frame on ether1");
    let (src, dst, sport, dport, payload) = parse_udp4(&frame[14..]);
    assert_eq!(src, Ipv4Address::UNSPECIFIED, "pre-lease wireless DHCP source");
    assert_eq!(dst, Ipv4Address::BROADCAST);
    assert_eq!((sport, dport), (68, 67));
    assert_eq!(payload, b"discover");

    ipifc::ctl(id1, b"remove", &[b"::", b"::"])
        .expect("pin (dhcp-scope): remove wireless preconfig");
    ipifc::ctl(id1, b"add", &[b"10.0.1.20", b"255.255.255.0"])
        .expect("pin (dhcp-scope): wireless lease");
    let base1 = eth_tx_log(1).len();
    proto::udp_write_data(dhcp1, &discover).expect("pin (dhcp-scope): wireless renewal write");
    stack::drive_stack();
    let log1 = eth_tx_log(1);
    let frame = log1[base1..]
        .iter()
        .rev()
        .find(|frame| frame.len() >= 14 && frame[12..14] == [0x08, 0x00])
        .expect("pin (dhcp-scope): renewal frame on ether1");
    let (src, _, sport, dport, _) = parse_udp4(&frame[14..]);
    assert_eq!(src, NIC1_IP, "post-lease wireless DHCP source");
    assert_eq!((sport, dport), (68, 67));

    push_eth_rx(
        0,
        1,
        eth_udp4(NIC0_MAC, peer_mac0, peer_ip0, NIC0_IP, 67, 68, b"offer0"),
    );
    push_eth_rx(
        1,
        1,
        eth_udp4(NIC1_MAC, peer_mac1, peer_ip1, NIC1_IP, 67, 68, b"offer1"),
    );
    let mut buf = alloc_vec(256);
    let n = proto::udp_read_data(dhcp0, &mut buf).expect("pin (dhcp-scope): wired reply") as usize;
    assert_eq!(&buf[52..n], b"offer0");
    let n = proto::udp_read_data(dhcp1, &mut buf).expect("pin (dhcp-scope): wireless reply") as usize;
    assert_eq!(&buf[52..n], b"offer1");

    conv::conv_close(Proto::Udp, wildcard);
    conv::conv_close(Proto::Udp, duplicate);
    conv::conv_close(Proto::Udp, dhcp1);
    conv::conv_close(Proto::Udp, dhcp0);
    leave_and_unbind_pair(id0, id1);
}

#[test]
fn outbound_selection_and_inbound_demux_per_interface() {
    use crate::devip::{arp, conv, ipifc, proto, route};
    let _serial = fresh_scripted_stack();
    arp::test_flush();
    route::ctl(b"flush").expect("pin (multi): flush routes");
    install_scripted_pair(false);
    let (id0, id1) = join_and_bind_pair();
    ipifc::ctl(id0, b"add", &[b"10.0.0.10", b"255.255.255.0"]).expect("pin (multi): add0");
    ipifc::ctl(id1, b"add", &[b"10.0.1.20", b"255.255.255.0"]).expect("pin (multi): add1");
    let base0 = eth_tx_log(0).len();
    let base1 = eth_tx_log(1).len();

    let peer_mac0 = [0x02, 0x00, 0x00, 0x00, 0x00, 0x50];
    let peer_mac1 = [0x02, 0x00, 0x00, 0x00, 0x00, 0x51];
    let peer_ip1 = Ipv4Address::new(10, 0, 1, 99);
    let peer_ip0 = Ipv4Address::new(10, 0, 0, 99);

    // Route-driven UDP connect picks ether1 and source 10.0.1.20.
    let u = conv::conv_alloc(Proto::Udp).expect("pin (multi): udp");
    proto::ctl_write(Proto::Udp, u, b"connect 10.0.1.99!7000").expect("pin (multi): udp connect");
    let snap = udp_conv_snapshot(u);
    assert_eq!(snap.2, mapped(NIC1_IP), "source address from ether1 lifc");
    assert_eq!(conv_sel(Proto::Udp, u), stack::CoreSel::Ether(1));
    proto::udp_write_data(u, b"hi").expect("pin (multi): udp write initial");
    // ARP request leaves ether1 only; snoop entry keyed to ether1.
    let log0 = eth_tx_log(0);
    let log1 = eth_tx_log(1);
    assert_eq!(log0.len(), base0, "ether0 emitted nothing");
    assert!(
        log1[base1..].iter().any(|f| f.len() >= 14 && f[12..14] == [0x08, 0x06]),
        "ether1 emitted an ARP request"
    );
    assert_eq!(arp::test_lookup_if(1, &mapped(peer_ip1)), Some(([0; 6], false)));
    assert_eq!(arp::test_lookup_if(0, &mapped(peer_ip1)), None);
    // Answer ARP on ether1; the UDP datagram leaves ether1 from 10.0.1.20.
    push_eth_rx(1, 1, eth_arp_reply(NIC1_MAC, peer_mac1, peer_ip1, NIC1_IP));
    stack::drive_stack();
    let log1 = eth_tx_log(1);
    let udp_frame = log1[base1..]
        .iter()
        .rev()
        .find(|f| f.len() >= 14 && f[12..14] == [0x08, 0x00])
        .expect("pin (multi): UDP frame on ether1");
    let inner = &udp_frame[14..];
    let (src, dst, sport, dport, payload) = parse_udp4(inner);
    assert_eq!((src, dst), (NIC1_IP, peer_ip1));
    assert_eq!(dport, 7000);
    assert_eq!(payload, b"hi");
    assert!(sport != 0);
    assert_eq!(eth_tx_log(0).len(), base0);
    assert_eq!(arp::test_lookup_if(1, &mapped(peer_ip1)), Some((peer_mac1, true)));

    // Explicit local address selects the owning interface and core.
    let u_exp = conv::conv_alloc(Proto::Udp).expect("pin (multi): udp explicit");
    proto::ctl_write(Proto::Udp, u_exp, b"connect 10.0.1.99!7001 10.0.0.10!7001")
        .expect("pin (multi): explicit connect");
    assert_eq!(udp_conv_snapshot(u_exp).2, mapped(NIC0_IP));
    assert_eq!(conv_sel(Proto::Udp, u_exp), stack::CoreSel::Ether(0));

    // Explicit announce on ether1 receives only its interface's frame.
    let ann = conv::conv_alloc(Proto::Udp).expect("pin (multi): udp announce");
    proto::ctl_write(Proto::Udp, ann, b"announce 10.0.1.20!8080").expect("pin (multi): announce1");
    proto::ctl_write(Proto::Udp, ann, b"headers").expect("pin (multi): headers1");
    push_eth_rx(
        1,
        2,
        eth_udp4(NIC1_MAC, peer_mac1, peer_ip1, NIC1_IP, 4000, 8080, b"in1"),
    );
    let mut buf = alloc_vec(256);
    let n = proto::udp_read_data(ann, &mut buf).expect("pin (multi): read ann1") as usize;
    assert_eq!(&buf[52..n], b"in1");
    assert_eq!(&buf[32..48], &mapped(NIC1_IP), "receiving address ether1");

    // Wildcard announce binds both Ethernet interfaces.
    let wc = conv::conv_alloc(Proto::Udp).expect("pin (multi): wildcard");
    proto::ctl_write(Proto::Udp, wc, b"announce *!9090").expect("pin (multi): wildcard announce");
    proto::ctl_write(Proto::Udp, wc, b"headers").expect("pin (multi): wildcard headers");
    let (wc_sel, wc_extras) = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        let c = &t.table(Proto::Udp)[wc];
        (c.sel, c.extra_socks.len())
    };
    assert_eq!(wc_sel, stack::CoreSel::Ether(0));
    assert_eq!(wc_extras, 1, "wildcard UDP socket also bound on ether1");
    push_eth_rx(
        0,
        3,
        eth_udp4(NIC0_MAC, peer_mac0, peer_ip0, NIC0_IP, 5000, 9090, b"from0"),
    );
    push_eth_rx(
        1,
        4,
        eth_udp4(NIC1_MAC, peer_mac1, peer_ip1, NIC1_IP, 5000, 9090, b"from1"),
    );
    let mut got = Vec::new();
    for _ in 0..2 {
        let mut rbuf = alloc_vec(256);
        let n = proto::udp_read_data(wc, &mut rbuf).expect("pin (multi): wildcard read") as usize;
        let ifc = rbuf[32..48].to_vec();
        let payload = rbuf[52..n].to_vec();
        got.push((ifc, payload));
    }
    assert!(got.iter().any(|(ifc, p)| ifc == &mapped(NIC0_IP) && p == b"from0"), "{got:?}");
    assert!(got.iter().any(|(ifc, p)| ifc == &mapped(NIC1_IP) && p == b"from1"), "{got:?}");

    // Headers-mode wildcard write chooses the outbound interface by route.
    let mut wbuf = alloc_vec(52);
    wbuf[0..16].copy_from_slice(&mapped(peer_ip1));
    wbuf[48..50].copy_from_slice(&7000u16.to_be_bytes());
    wbuf[50..52].copy_from_slice(&9090u16.to_be_bytes());
    wbuf.extend_from_slice(b"out1");
    let wc_base0 = eth_tx_log(0).len();
    let wc_base1 = eth_tx_log(1).len();
    proto::udp_write_data(wc, &wbuf).expect("pin (multi): wildcard write");
    stack::drive_stack();
    let log1 = eth_tx_log(1);
    let out_frame = log1[wc_base1..]
        .iter()
        .rev()
        .find(|f| f.len() >= 14 && f[12..14] == [0x08, 0x00])
        .expect("pin (multi): outbound wildcard frame");
    assert_eq!(eth_tx_log(0).len(), wc_base0, "wildcard routed write used ether1 only");
    let (src, dst, sport, dport, payload) = parse_udp4(&out_frame[14..]);
    assert_eq!((src, dst), (NIC1_IP, peer_ip1));
    assert_eq!((sport, dport), (9090, 7000));
    assert_eq!(payload, b"out1");

    // TCP wildcard announce pools both interfaces; a SYN on ether1 is
    // accepted into an accepted conv on ether1.
    let tcp = conv::conv_alloc(Proto::Tcp).expect("pin (multi): tcp announce");
    proto::ctl_write(Proto::Tcp, tcp, b"announce *!7070").expect("pin (multi): tcp wildcard");
    let pool_sels: Vec<stack::CoreSel> = {
        let node = crate::mcslock::LockNode::new();
        let t = crate::devip::conv::TABLES.lock(&node);
        t.table(Proto::Tcp)[tcp].pools.iter().map(|p| p.sel()).collect()
    };
    assert_eq!(pool_sels, vec![stack::CoreSel::Ether(0), stack::CoreSel::Ether(1)]);
    // Neighbor answer for the caller on ether1, then the SYN.
    push_eth_rx(1, 5, eth_arp_reply(NIC1_MAC, peer_mac1, peer_ip1, NIC1_IP));
    let syn_ip = tcp4_frame(
        peer_ip1,
        NIC1_IP,
        12345,
        7070,
        100,
        None,
        TcpControl::Syn,
        &[],
    );
    push_eth_rx(1, 6, eth_wrap(NIC1_MAC, peer_mac1, 0x0800, &syn_ip));
    assert!(eth_tx_log(0).iter().all(|f| !(f.len() >= 14 && f[12..14] == [0x08, 0x00] && {
        let ip = Ipv4Packet::new_checked(&f[14..]).ok();
        ip.map_or(false, |ip| ip.next_header() == IpProtocol::Tcp)
    })));
    assert!(eth_tx_log(1).iter().any(|f| {
        f.len() >= 14
            && f[12..14] == [0x08, 0x00]
            && Ipv4Packet::new_checked(&f[14..])
                .ok()
                .map_or(false, |ip| ip.next_header() == IpProtocol::Tcp)
    }));
    let listen = tcp_listen_chan(tcp);
    let nc = crate::devip::open(&listen, crate::dat::OREAD).expect("pin (multi): listen pop");
    let nid = crate::devip::qconv(nc.qid.path) as usize;
    assert_eq!(conv_sel(Proto::Tcp, nid), stack::CoreSel::Ether(1), "accepted conv lives on announcer interface");
    assert_eq!(udp_conv_snapshot(ann).2, mapped(NIC1_IP));
    crate::devip::close(&nc);

    conv::conv_close(Proto::Tcp, tcp);
    conv::conv_close(Proto::Udp, u);
    conv::conv_close(Proto::Udp, u_exp);
    conv::conv_close(Proto::Udp, ann);
    conv::conv_close(Proto::Udp, wc);
    leave_and_unbind_pair(id0, id1);
}

#[test]
fn per_interface_slaac_link_local_and_ra_are_independent() {
    use crate::devip::ipifc;
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    crate::devip::route::ctl(b"flush").expect("pin (slaac): flush");
    install_scripted_pair(true);
    let (id0, id1) = join_and_bind_pair();

    let ll0 = stack::link_local_addr(NIC0_MAC);
    let ll1 = stack::link_local_addr(NIC1_MAC);
    {
        let g = stack::enter_stack();
        for (i, ll) in [(0usize, ll0), (1usize, ll1)] {
            let core = g.ethers[i].as_ref().unwrap();
            assert!(
                core.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address().octets() == ll && c.prefix_len() == 64)),
                "ether{i} has its own EUI-64 link-local"
            );
            assert!(core.iface.has_multicast_group(smoltcp::wire::Ipv6Address::new(0xff02, 0, 0, 0, 0, 0, 0, 1)));
        }
    }
    // Per-interface RA parameters do not share state.
    ipifc::ctl(id1, b"ra6", &[b"recvra", b"1", b"ttl", b"61"]).expect("pin (slaac): ra6 ether1");
    let s0 = String::from_utf8_lossy(&ipifc::status(id0)).into_owned();
    let s1 = String::from_utf8_lossy(&ipifc::status(id1)).into_owned();
    assert!(s0.contains("recvra 0") && s0.contains("ttl 255"), "{s0:?}");
    assert!(s1.contains("recvra 1") && s1.contains("ttl 61"), "{s1:?}");
    // DHCPv4 preconfig on ether0 doesn't affect SLAAC on ether1.
    ipifc::ctl(id0, b"add", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (slaac): preconfig ether0");
    let prefix = smoltcp::wire::Ipv6Address::new(0x2001, 0xdb8, 0x1, 0, 0, 0, 0, 0);
    let router = smoltcp::wire::Ipv6Address::new(0xfe80, 0, 0, 0, 0, 0, 0, 2);
    push_eth_rx(
        1,
        1,
        eth_ra_frame([0x33, 0x33, 0, 0, 0, 1], [0x02, 0, 0, 0, 0, 2], router, prefix),
    );
    stack::drive_stack();
    let mut expected = prefix.octets();
    expected[8] = NIC1_MAC[0] ^ 0x02;
    expected[9..11].copy_from_slice(&NIC1_MAC[1..3]);
    expected[11] = 0xff;
    expected[12] = 0xfe;
    expected[13..16].copy_from_slice(&NIC1_MAC[3..6]);
    {
        let g = stack::enter_stack();
        let c0 = g.ethers[0].as_ref().unwrap();
        let c1 = g.ethers[1].as_ref().unwrap();
        assert!(
            c1.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address().octets() == expected)),
            "ether1 learned the SLAAC prefix address: {:?}",
            c1.iface.ip_addrs()
        );
        assert!(
            !c0.iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address().octets()[0..8] == expected[0..8])),
            "ether0 did not learn ether1's prefix: {:?}",
            c0.iface.ip_addrs()
        );
    }
    ipifc::ctl(id0, b"remove", &[b"0.0.0.0", b"0.0.0.0"]).expect("pin (slaac): remove preconfig");
    leave_and_unbind_pair(id0, id1);
}

#[test]
fn dual_stack_dhcp_ipv4_and_slaac_ipv6_coexist_on_one_interface() {
    use crate::devip::ipifc;
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    crate::devip::route::ctl(b"flush").expect("pin (dual): flush");
    install_scripted_pair(true);
    let (id0, id1) = join_and_bind_pair();
    ipifc::ctl(id0, b"add", &[b"10.0.0.10", b"255.255.255.0"]).expect("pin (dual): dhcp v4");
    ipifc::ctl(id0, b"add6", &[b"fec0::", b"64"]).expect("pin (dual): explicit v6");
    let prefix = smoltcp::wire::Ipv6Address::new(0x2001, 0xdb8, 0x2, 0, 0, 0, 0, 0);
    let router = smoltcp::wire::Ipv6Address::new(0xfe80, 0, 0, 0, 0, 0, 0, 2);
    push_eth_rx(
        0,
        1,
        eth_ra_frame([0x33, 0x33, 0, 0, 0, 1], [0x02, 0, 0, 0, 0, 2], router, prefix),
    );
    stack::drive_stack();
    let mut slaac = prefix.octets();
    slaac[8] = NIC0_MAC[0] ^ 0x02;
    slaac[9..11].copy_from_slice(&NIC0_MAC[1..3]);
    slaac[11] = 0xff;
    slaac[12] = 0xfe;
    slaac[13..16].copy_from_slice(&NIC0_MAC[3..6]);
    let ll0 = stack::link_local_addr(NIC0_MAC);
    {
        let g = stack::enter_stack();
        let c0 = g.ethers[0].as_ref().unwrap();
        let addrs = c0.iface.ip_addrs();
        assert!(
            addrs.iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == [10, 0, 0, 10])),
            "DHCP IPv4 retained beside IPv6: {addrs:?}"
        );
        assert!(
            addrs.iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address().octets() == ll0 && c.prefix_len() == 64)),
            "EUI-64 link-local retained: {addrs:?}"
        );
        assert!(
            addrs.iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.address().octets() == slaac)),
            "SLAAC global learned: {addrs:?}"
        );
        assert!(
            addrs.iter().any(|a| matches!(a, IpCidr::Ipv6(c) if c.prefix_len() == 64 && c.address().octets()[0..2] == [0xfe, 0xc0])),
            "explicit add6 retained: {addrs:?}"
        );
        assert!(addrs.len() >= 4, "all four dual-stack addresses fit: {addrs:?}");
    }
    leave_and_unbind_pair(id0, id1);
}

#[test]
fn link_change_flushes_only_its_interface_neighbor_view() {
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    crate::devip::arp::test_seed_if(0, [10, 0, 0, 2], [0xaa, 0, 0, 0, 0, 2]);
    crate::devip::arp::test_seed_if(1, [10, 0, 1, 2], [0xbb, 0, 0, 0, 0, 2]);
    crate::devip::stack::link_changed_if(1);
    crate::devip::stack::drain_link_debt_index_for_test(1);
    assert_eq!(
        crate::devip::arp::test_lookup_if(0, &mapped(Ipv4Address::new(10, 0, 0, 2))),
        Some(([0xaa, 0, 0, 0, 0, 2], true)),
        "ether0's neighbor view survives"
    );
    assert_eq!(
        crate::devip::arp::test_lookup_if(1, &mapped(Ipv4Address::new(10, 0, 1, 2))),
        None,
        "ether1's neighbor view flushes"
    );
    crate::devip::arp::test_flush();
}

#[test]
fn arp_ether_interface_medium_spelling_and_per_interface_flush() {
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    crate::devip::arp::write(b"add ether1 10.9.9.9 aa:bb:cc:dd:ee:ff").expect("pin (arp-if): add ether1");
    let mut chan = crate::dat::Chan::new(
        crate::dat::DEV_IP,
        crate::dat::Qid { path: crate::devip::qid(0, 0, crate::devip::QARP), vers: 0, typ: 0 },
        0,
    );
    let mut buf = alloc_vec(90);
    let n = crate::devip::arp::read(&mut chan, &mut buf, 0).expect("pin (arp-if): read") as usize;
    assert_eq!(n, 90);
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("ether1 "));
    crate::devip::arp::flush_if(1);
    assert_eq!(crate::devip::arp::test_len(), 0);
}


#[test]
fn ipv6_default_routes_are_per_interface_and_distinct_from_ipv4() {
    use crate::devip::{ipifc, route};
    use smoltcp::wire::{IpAddress as SAddr, Ipv6Address};
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    route::ctl(b"flush").expect("pin (v6route): flush");
    install_scripted_pair(false);
    let (id0, id1) = join_and_bind_pair();
    assert!(
        ipifc::ctl(id0, b"add", &[b"fec0:1::10", b"/64"]).is_ok(),
        "pin (v6route): v6 add0"
    );
    assert!(
        ipifc::ctl(id1, b"add", &[b"fec0:2::20", b"/64"]).is_ok(),
        "pin (v6route): v6 add1"
    );
    let gw0 = Ipv6Address::new(0xfec0, 1, 0, 0, 0, 0, 0, 1);
    let gw1 = Ipv6Address::new(0xfec0, 2, 0, 0, 0, 0, 0, 1);
    let mut cmd = b"add :: :: ".to_vec();
    cmd.extend_from_slice(format!("{gw0}").as_bytes());
    route::ctl(&cmd).expect("pin (v6route): default0");
    let mut cmd = b"add :: :: ".to_vec();
    cmd.extend_from_slice(format!("{gw1}").as_bytes());
    route::ctl(&cmd).expect("pin (v6route): default1");
    let ext6 = Ipv6Address::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 0x99).octets();
    assert_eq!(route::lookup(&ext6).unwrap().ifindex, Some(0));
    assert!(route::lookup(&mapped(Ipv4Address::new(8, 8, 8, 8))).is_none(), "v6 default does not match v4");
    {
        let g = stack::enter_stack();
        let c0 = g.ethers[0].as_ref().unwrap();
        let c1 = g.ethers[1].as_ref().unwrap();
        assert_eq!(
            c0.iface.routes().get_default_ipv6_route().unwrap().via_router,
            SAddr::Ipv6(gw0)
        );
        assert_eq!(
            c1.iface.routes().get_default_ipv6_route().unwrap().via_router,
            SAddr::Ipv6(gw1)
        );
    }
    route::ctl(b"prefer ether1").expect("pin (v6route): prefer ether1");
    assert_eq!(route::lookup(&ext6).unwrap().ifindex, Some(1));
    route::ctl(b"remove :: :: ether0").expect("pin (v6route): remove default0");
    assert_eq!(route::lookup(&ext6).unwrap().ifindex, Some(1));
    route::ctl(b"prefer").expect("pin (v6route): clear prefer");
    route::ctl(b"flush").expect("pin (v6route): flush");
    assert!(route::lookup(&ext6).is_none());
    leave_and_unbind_pair(id0, id1);
}

#[test]
fn ipifc_remove_address_is_scoped_to_its_interface() {
    use crate::devip::{ipifc, route};
    let _serial = fresh_scripted_stack();
    crate::devip::arp::test_flush();
    route::ctl(b"flush").expect("pin (rmif): flush");
    install_scripted_pair(false);
    let (id0, id1) = join_and_bind_pair();
    ipifc::ctl(id0, b"add", &[b"10.5.5.10", b"255.255.255.0"]).expect("pin (rmif): add0");
    ipifc::ctl(id1, b"add", &[b"10.5.5.10", b"255.255.255.0"]).expect("pin (rmif): add1");
    let s0 = String::from_utf8_lossy(&ipifc::status(id0)).into_owned();
    let s1 = String::from_utf8_lossy(&ipifc::status(id1)).into_owned();
    assert!(s0.contains("10.5.5.10") && s1.contains("10.5.5.10"));
    ipifc::ctl(id0, b"remove", &[b"10.5.5.10", b"255.255.255.0"]).expect("pin (rmif): remove0");
    let s0 = String::from_utf8_lossy(&ipifc::status(id0)).into_owned();
    let s1 = String::from_utf8_lossy(&ipifc::status(id1)).into_owned();
    assert!(!s0.contains("10.5.5.10"), "ether0 address removed: {s0:?}");
    assert!(s1.contains("10.5.5.10"), "ether1 address untouched: {s1:?}");
    assert_eq!(
        route::lookup(&mapped(Ipv4Address::new(10, 5, 5, 7))).unwrap().ifindex,
        Some(1),
        "only ether1's local route remains"
    );
    {
        let g = stack::enter_stack();
        assert!(!g.ethers[0].as_ref().unwrap().iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == [10, 5, 5, 10])));
        assert!(g.ethers[1].as_ref().unwrap().iface.ip_addrs().iter().any(|a| matches!(a, IpCidr::Ipv4(c) if c.address().octets() == [10, 5, 5, 10])));
    }
    leave_and_unbind_pair(id0, id1);
}
