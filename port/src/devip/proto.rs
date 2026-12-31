//! Protocol control and data paths for ICMP, ICMPv6, UDP and TCP.
//!
//! Control writes use a 64-byte command buffer and whitespace-delimited
//! fields (devip.c:1115-1176). Dispatch the generic
//! verbs first, then the proto's own ctl, then the exact error strings
//! ("short control request" on an empty write, "unknown control request"
//! on an unrecognized verb).
//!
//! Blocking loops register and then recheck readiness under `STACK`.
//! smoltcp wakers are one-shot and edge-triggered: data or FIN received
//! before registration will not trigger another wake. After registration,
//! the arch wake flag covers the interval between unlock and block.
//! Re-arm on each retry, including after spurious wakes. Two exceptions,
//! both because the library has no predicate to ask: a packet socket's
//! `can_send` counts slots and knows nothing of the payload ring's room
//! (its send waker fires only when the device takes a packet), so the
//! icmp, icmp6 and udp writes ask by doing the send itself under the
//! lock — sent, and the loop is done; not, and it sleeps; and the udp
//! read asks two more under its table lock — a datagram queued for the
//! conv already (a drain on another CPU queues one and wakes the conv's
//! waiters, none registered yet), and one on the feeding socket that the
//! drain will move.  The listen open in devip.rs drives after its arming
//! and pops the pool again.
//!
//! Validate before calling smoltcp and translate failures to devip errors:
//! hop_limit 0 is never passed to smoltcp (it panics); socket-buffer
//! pressure maps to the blocking write shape, never a panic.
//!
//! ICMP (contract §7): the conv's lport IS the ICMP ident — on write the
//! kernel OVERWRITES the packet's ident field with c->lport (icmpkick,
//! icmp.c:186) and zeroes the checksum (smoltcp recomputes at emit); the
//! read delivers the packet WITH its 20-byte IPv4 header area
//! (ICMP_IPSIZE, icmp.c's full-block qpass + ping.c's
//! `geticmp(buf)=buf+20`); both directions carry this prefix.
//! smoltcp mapping: `icmp::Endpoint::Ident(lport)` accepts EchoRequest
//! AND EchoReply with the matching ident — ping receives its own
//! looped-back request and filters by type (recorded in §7).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use core::sync::atomic::{AtomicU64, Ordering};

use smoltcp::socket::icmp;
use smoltcp::socket::tcp;
use smoltcp::socket::udp;
use smoltcp::storage::{PacketBuffer, PacketMetadata};
use smoltcp::time::Duration;
use smoltcp::wire::{IpAddress, IpEndpoint, IpListenEndpoint, Ipv4Address, Ipv6Address};

use crate::mcslock::LockNode;
use crate::Result;

use super::conv::{self, ConvState, Proto};
use super::stack;
use super::{IP_NOADDR, atoi, format_ip, is_v4, parse_ip, v4_of, v4prefix_of};

// ---------------------------------------------------------------------------
// The icmp stats counters (contract §7 — bridge-maintained per P-M;
// smoltcp exposes none; atomics so the read path needs no lock).
// ---------------------------------------------------------------------------

static IN_MSGS: AtomicU64 = AtomicU64::new(0);
static IN_ERRORS: AtomicU64 = AtomicU64::new(0);
static OUT_MSGS: AtomicU64 = AtomicU64::new(0);
static CSUM_ERRS: AtomicU64 = AtomicU64::new(0);
static LEN_ERRS: AtomicU64 = AtomicU64::new(0);
static HLEN_ERRS: AtomicU64 = AtomicU64::new(0);

/// Per-type in/out counters (icmp.c's Icmppriv in[Maxtype+1]/out[]).
static TYPE_IN: [AtomicU64; 19] = [const { AtomicU64::new(0) }; 19];
static TYPE_OUT: [AtomicU64; 19] = [const { AtomicU64::new(0) }; 19];

/// The per-type names (icmp.c's icmpnames[]; holes print numerically).
const ICMP_NAMES: [Option<&[u8]>; 19] = [
    Some(b"EchoReply"),       // 0
    None,
    None,
    Some(b"Unreachable"),     // 3
    Some(b"SrcQuench"),       // 4
    Some(b"Redirect"),        // 5
    None,
    None,
    Some(b"EchoRequest"),     // 8
    None,
    None,
    Some(b"TimeExceed"),      // 11
    Some(b"InParmProblem"),   // 12
    Some(b"Timestamp"),       // 13
    Some(b"TimestampReply"),  // 14
    Some(b"InfoRequest"),     // 15
    Some(b"InfoReply"),       // 16
    Some(b"AddrMaskRequest"), // 17
    Some(b"AddrMaskReply"),   // 18
];

// ---------------------------------------------------------------------------
// The ctl dispatch (devip.c's ipwrite Qctl arm).
// ---------------------------------------------------------------------------

/// A ctl-file write (parsecmd's tokenize on " \t\r\n" after the 64-byte
/// cmdbuf bound). Returns the original byte count on success.
pub(crate) fn ctl_write(p: Proto, id: usize, buf: &[u8]) -> Result<u64> {
    let n = buf.len();
    // Reserve one byte of the donor's 64-byte command buffer for the terminator.
    let text = &buf[..n.min(63)];
    let mut fields: Vec<&[u8]> = Vec::new();
    for w in text.split(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n') {
        if !w.is_empty() {
            fields.push(w);
        }
    }
    if fields.is_empty() {
        return Err("short control request");
    }
    let verb = fields[0];
    let args = &fields[1..];
    match verb {
        b"connect" => ctl_connect(p, id, args)?,
        b"announce" => ctl_announce(p, id, args)?,
        // bindctlmsg (devip.c:1047-1058): the PROTO's own bind when it
        // has one (ipifc's ipifcbind — the medium bind), else the
        // generic Fsstdbind (set local port only).
        b"bind" => {
            if p == Proto::Ipifc {
                super::ipifc::ctl(id, verb, args)?;
            } else {
                ctl_bind(p, id, args)?;
            }
        }
        b"ttl" => {
            // ttlctlmsg (devip.c:1069-1076): no arg → MAXTTL.
            let v = match args.first() {
                None => conv::MAX_TTL,
                Some(a) => atoi(a),
            };
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            t.table_mut(p)[id].ttl = v;
            // Apply to a live socket — NEVER hop_limit 0 (smoltcp
            // panics; the panic-boundary rule).  The conv records the
            // file-visible value regardless (the donor allows ttl 0;
            // the wire value keeps the last valid one — a recorded
            // mapping corner).
            if v > 0 && v <= 255 {
                let socks = t.table(p)[id].sockets();
                if !socks.is_empty() {
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    for (sel, h) in socks {
                        if let Some(core) = g.core_mut(sel) {
                            apply_hop_limit(core, p, h, v as u8);
                        }
                    }
                }
            }
        }
        b"tos" => {
            // tosctlmsg (devip.c:1061-1067): no arg → 0.  smoltcp has no
            // per-packet tos knob on the socket emit path — the value is
            // recorded on the conv (the file-visible truth); the wire
            // tos stays 0.
            let v = match args.first() {
                None => 0,
                Some(a) => atoi(a),
            };
            {
                let node = LockNode::new();
                let mut t = conv::TABLES.lock(&node);
                t.table_mut(p)[id].tos = v;
            }
        }
        b"ignoreadvice" => {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            t.table_mut(p)[id].ignoreadvice = true;
        }
        b"addmulti" => ctl_addmulti(p, id, args)?,
        b"remmulti" => ctl_remmulti(p, id, args)?,
        b"maxfragsize" => {
            // [man-vs-src] source-only verb (devip.c:1165-1169).
            let Some(a) = args.first() else { return Err("maxfragsize needs size") };
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            t.table_mut(p)[id].maxfragsize = atoi(a);
        }
        _ => {
            // The proto fallthrough; a reject is a note-worthy parse
            // event — netlog under the proto's flag.
            let r = proto_ctl(p, id, verb, args);
            if r.is_err() {
                let flag = match p {
                    Proto::Tcp => super::netlog::LOG_TCP,
                    Proto::Udp => super::netlog::LOG_UDP,
                    Proto::Icmp | Proto::Icmp6 => super::netlog::LOG_ICMP,
                    _ => super::netlog::LOG_IP,
                };
                super::netlog::emit(
                    flag,
                    alloc::format!(
                        "devip: ctl parse reject on {} conv {}: {}",
                        alloc::string::String::from_utf8_lossy(p.name()),
                        id,
                        alloc::string::String::from_utf8_lossy(verb)
                    )
                    .into_bytes(),
                );
            }
            r?;
        }
    }
    // Every mutating ctl write ends with a drive (the
    // loopback's synchronous TX loop lands replies in the same file-op
    // context).
    stack::drive_stack();
    Ok(n as u64)
}

/// The proto's own ctl verbs (the `x->ctl` fallthrough).  icmp has NONE
/// (`icmp->ctl = nil`); ipifc's live in ipifc.rs; udp's `headers` is
/// udp_ctl; tcp's set (close/hangup/hangupxmit/keepalive/checksum/
/// tcpporthogdefense — contract §5.1) is tcp_ctl.
fn proto_ctl(p: Proto, id: usize, verb: &[u8], args: &[&[u8]]) -> Result<()> {
    match p {
        Proto::Ipifc => super::ipifc::ctl(id, verb, args),
        Proto::Udp => udp_ctl(id, verb, args),
        Proto::Tcp => tcp_ctl(id, verb, args),
        Proto::Icmp6 => icmp6_ctl(id, verb, args),
        _ => Err("unknown control request"),
    }
}

// ---------------------------------------------------------------------------
// The generic verbs (contract §4).
// ---------------------------------------------------------------------------

/// `connect <ip>!<port>[!r] [<local>]` (connectctlmsg + Fsstdconnect,
/// devip.c:951-977 + 908-942).  For icmp the proto connect is
/// synchronous (no handshake — the donor's sleep returns immediately
/// via Fsconnected). TCP waits for handshake completion, failure or timeout.
fn ctl_connect(p: Proto, id: usize, args: &[&[u8]]) -> Result<()> {
    if p == Proto::Ipifc {
        return Err("connect not supported");
    }
    match args.len() {
        1 | 2 => {}
        _ => return Err("bad args to connect"),
    }
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(p)[id];
        if c.state != ConvState::Idle {
            return Err("connection in use");
        }
        // setraddrport (devip.c:885-903): addr!port[!r].
        let (raddr, rport, restricted, bracketed) = parse_raddrport(args[0])?;
        if bracketed {
            // Log only the bracketed variant of the dial text.
            crate::println!(
                "devip: {} connect [{}]: the bracketed dial text",
                alloc::string::String::from_utf8_lossy(p.name()),
                alloc::string::String::from_utf8_lossy(&crate::devip::format_ip(&raddr))
            );
        }
        c.raddr = raddr;
        c.rport = rport;
        if restricted {
            c.restricted = true;
        }
        c.state = ConvState::Connecting;
        let bind_res = match args.len() {
            1 => {
                // setladdr: the local address closest to the remote
                // (address-class demux — contract §12.4), then setlport.
                c.laddr = super::ipifc::find_local_ip(&c.raddr);
                conv::setlport(&mut t, p, id)
            }
            2 => {
                let (ra, rp) = {
                    let c2 = &t.table(p)[id];
                    (c2.raddr, c2.rport)
                };
                set_laddrport(&mut t, p, id, args[1], false, ra, rp)
            }
            _ => unreachable!(),
        };
        if let Err(e) = bind_res {
            let c = &mut t.table_mut(p)[id];
            c.state = ConvState::Idle;
            c.laddr = IP_NOADDR;
            c.lport = 0;
            c.raddr = IP_NOADDR;
            c.rport = 0;
            c.restricted = false;
            return Err(e);
        }
    }
    // Before the handshake, restore Idle so the same conv can retry.
    // A refused or timed-out TCP handshake instead leaves the conv
    // Connected with the error recorded by `tcp_connect_fail`.
    if let Err(reason) = connect_proto(p, id) {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(p)[id];
        if c.state == ConvState::Connecting {
            c.state = ConvState::Idle;
            c.laddr = IP_NOADDR;
            c.lport = 0;
            c.raddr = IP_NOADDR;
            c.rport = 0;
            c.restricted = false;
        }
        return Err(reason);
    }
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        t.table_mut(p)[id].state = ConvState::Connected;
    }
    // A reader that blocked before the socket existed re-checks now.
    conv::wake_conv(p, id);
    Ok(())
}

/// `announce <X>` (announcectlmsg + Fsstdannounce, devip.c:1004-1030):
/// X is `[addr!]port` — a decimal port, `*` (the wildcard announce), or
/// the `addr!port` form libc's announce() actually writes (`announce
/// *!7` for tcpecho). Use the announcing form of `setladdrport`.
fn ctl_announce(p: Proto, id: usize, args: &[&[u8]]) -> Result<()> {
    if p == Proto::Ipifc {
        return Err("announce not supported");
    }
    if args.len() != 1 {
        return Err("bad args to announce");
    }
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        {
            let c = &mut t.table_mut(p)[id];
            if c.state != ConvState::Idle {
                return Err("connection in use");
            }
            // Fsstdannounce: raddr/rport cleared; laddr/lport are
            // set_laddrport's to write.
            c.raddr = IP_NOADDR;
            c.rport = 0;
            c.state = ConvState::Announcing;
        }
        if let Err(e) = set_laddrport(&mut t, p, id, args[0], true, IP_NOADDR, 0) {
            let c = &mut t.table_mut(p)[id];
            c.state = ConvState::Idle;
            c.laddr = IP_NOADDR;
            c.lport = 0;
            return Err(e);
        }
    }
    if let Err(reason) = announce_proto(p, id) {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(p)[id];
        if c.state == ConvState::Announcing {
            c.state = ConvState::Idle;
            c.laddr = IP_NOADDR;
            c.lport = 0;
        }
        return Err(reason);
    }
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        t.table_mut(p)[id].state = ConvState::Announced;
    }
    conv::wake_conv(p, id);
    Ok(())
}

/// `bind <X>` (bindctlmsg → Fsstdbind, devip.c:1036-1058): set the
/// local port only (APE sockets emulation; unused natively).
fn ctl_bind(p: Proto, id: usize, args: &[&[u8]]) -> Result<()> {
    if args.len() != 1 {
        return Err("bad args to bind");
    }
    let node = LockNode::new();
    let mut t = conv::TABLES.lock(&node);
    let (raddr, rport) = {
        let c = &t.table(p)[id];
        (c.raddr, c.rport)
    };
    set_laddrport(&mut t, p, id, args[0], false, raddr, rport)
}

/// `addmulti <ifc-ip> [mcast-ip]` (devip.c:1148-1164): the 2-field form
/// takes the interface address and uses c->raddr as the group; the
/// 3-field form takes f[1] = interface, f[2] = group (the donor's
/// argument order), validates the group, and records the membership.
fn ctl_addmulti_records(p: Proto, id: usize, args: &[&[u8]]) -> Result<Vec<([u8; 16], [u8; 16])>> {
    if args.is_empty() {
        return Err("addmulti needs interface address");
    }
    let node = LockNode::new();
    let mut t = conv::TABLES.lock(&node);
    let c = &mut t.table_mut(p)[id];
    let (ma, ia) = match args.len() {
        1 => {
            // 2 fields total: raddr must be multicast, f[1] is the ifc.
            if !is_multicast(&c.raddr) {
                return Err("addmulti for a non multicast address");
            }
            let ia = parse_ip(args[0]).ok_or("bad ip address syntax")?;
            (c.raddr, ia)
        }
        _ => {
            // Accept either order when exactly one address is multicast.
            // Otherwise parse interface first, then group, as in devip.c.
            let a = parse_ip(args[0]).ok_or("bad ip address syntax")?;
            let b = parse_ip(args[1]).ok_or("bad ip address syntax")?;
            let (ia, ma) = if !is_multicast(&a) && is_multicast(&b) {
                (a, b)
            } else if is_multicast(&a) && !is_multicast(&b) {
                (b, a)
            } else {
                (a, b)
            };
            if !is_multicast(&ma) {
                return Err("addmulti for a non multicast address");
            }
            (ma, ia)
        }
    };
    // A duplicate membership is the donor's "it's already there" no-op.
    if c.mcast.iter().any(|(m, i)| *m == ma && *i == ia) {
        return Ok(Vec::new());
    }
    c.mcast.push((ma, ia));
    Ok(alloc::vec![(ma, ia)])
}

fn ctl_addmulti(p: Proto, id: usize, args: &[&[u8]]) -> Result<()> {
    let memberships = ctl_addmulti_records(p, id, args)?;
    for (ma, ia) in memberships {
        join_group(ma);
        super::ipifc::add_multi_self(&ia, &ma);
    }
    Ok(())
}

/// Join one IPv4/IPv6 multicast group on the ether core and register its
/// derived MAC with the software RX filter.  Loopback-only tests no-op
/// (smoltcp reports no ether core; the filter has no netif either).
fn join_group(group: [u8; 16]) {
    let sel = demux_addr(&group);
    let Some(ifindex) = sel.ifindex() else { return };
    let addr = if let Some(v4) = v4_of(&group) {
        smoltcp::wire::IpAddress::Ipv4(smoltcp::wire::Ipv4Address::from(v4))
    } else {
        smoltcp::wire::IpAddress::Ipv6(smoltcp::wire::Ipv6Address::from(group))
    };
    let node = LockNode::new();
    let mut g = stack::STACK.lock(&node);
    if let Some(core) = g.core_mut(sel) {
        let _ = core.iface.join_multicast_group(addr);
    }
    drop(g);
    if let Some(mac) = crate::netif::multicast_mac(&group) {
        crate::netif::add_multicast_if(ifindex, mac);
    }
}

fn leave_group(group: [u8; 16]) {
    let sel = demux_addr(&group);
    let Some(ifindex) = sel.ifindex() else { return };
    let addr = if let Some(v4) = v4_of(&group) {
        smoltcp::wire::IpAddress::Ipv4(smoltcp::wire::Ipv4Address::from(v4))
    } else {
        smoltcp::wire::IpAddress::Ipv6(smoltcp::wire::Ipv6Address::from(group))
    };
    let node = LockNode::new();
    let mut g = stack::STACK.lock(&node);
    if let Some(core) = g.core_mut(sel) {
        let _ = core.iface.leave_multicast_group(addr);
    }
    drop(g);
    if let Some(mac) = crate::netif::multicast_mac(&group) {
        crate::netif::remove_multicast_if(ifindex, mac);
    }
}

/// `remmulti <ip>` names the interface. With a multicast remote, remove
/// just that group if present. Otherwise remove all recorded memberships
/// on the interface, returning an error if none exist.
fn ctl_remmulti(p: Proto, id: usize, args: &[&[u8]]) -> Result<()> {
    if args.is_empty() {
        return Err("remmulti needs interface address");
    }
    let removed = {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(p)[id];
        if is_multicast(&c.raddr) {
            let ia = parse_ip(args[0]).ok_or("bad ip address syntax")?;
            let ma = c.raddr;
            match c.mcast.iter().position(|(m, i)| *m == ma && *i == ia) {
                Some(pos) => {
                    c.mcast.remove(pos);
                    alloc::vec![(ma, ia)]
                }
                None => Vec::new(),
            }
        } else {
            let ia = parse_ip(args[0]).ok_or("bad ip address syntax")?;
            if !c.mcast.iter().any(|(_, i)| *i == ia) {
                return Err("remmulti for a non multicast address");
            }
            let mut removed = Vec::new();
            let mut i = 0;
            while i < c.mcast.len() {
                if c.mcast[i].1 == ia {
                    removed.push(c.mcast.remove(i));
                } else {
                    i += 1;
                }
            }
            removed
        }
    };
    for (ma, ia) in removed {
        leave_group(ma);
        super::ipifc::remove_multi_self(&ia, &ma);
    }
    Ok(())
}

/// setladdrport (devip.c:831-883): `[address!]port[!r]` — the `!r`
/// suffix is meaningless on local ports (ignored by the source).
fn set_laddrport(
    t: &mut conv::ConvTables,
    p: Proto,
    id: usize,
    s: &[u8],
    announcing: bool,
    _raddr: [u8; 16],
    _rport: u16,
) -> Result<()> {
    // Split on the FIRST '!'; a trailing "r" flag is ignored (the
    // donor's `strcmp(p, "r") == 0 → p = nil`).
    let (head, port_str) = match s.iter().position(|&b| b == b'!') {
        Some(i) => {
            let rest = &s[i + 1..];
            // A second '!' introduces the flag section.
            let (port, _flag) = match rest.iter().position(|&b| b == b'!') {
                Some(j) => (&rest[..j], Some(&rest[j + 1..])),
                None => (rest, None),
            };
            (&s[..i], port)
        }
        None => (&s[..0], s),
    };
    t.table_mut(p)[id].lport = 0;
    if s.iter().position(|&b| b == b'!').is_none() {
        // Bare port: laddr = IPnoaddr when announcing, else the local
        // address for the conv's current raddr (setladdr's shape).
        if announcing {
            t.table_mut(p)[id].laddr = IP_NOADDR;
        } else {
            let raddr = t.table(p)[id].raddr;
            t.table_mut(p)[id].laddr = super::ipifc::find_local_ip(&raddr);
        }
    } else if head == b"*" {
        t.table_mut(p)[id].laddr = IP_NOADDR;
    } else {
        let addr = parse_ip(unbracket(head)).ok_or("bad ip address syntax")?;
        if !super::ipifc::ip_for_me(&addr) {
            return Err("not a local IP address");
        }
        t.table_mut(p)[id].laddr = addr;
    }
    // One process can get all connections (the wildcard announce).
    if announcing && port_str == b"*" {
        return conv::setluniqueport(t, p, id, 0);
    }
    // atoi semantics (donor): a non-numeric port reads as 0 (a random
    // port via setlport upstream).
    let port = atoi(port_str) as u16;
    if port == 0 {
        conv::setlport(t, p, id)
    } else {
        conv::setluniqueport(t, p, id, port)
    }
}

/// Accept both `[v6]!port` and unbracketed address text.
fn unbracket(s: &[u8]) -> &[u8] {
    match (s.first(), s.last()) {
        (Some(b'['), Some(b']')) if s.len() > 2 => &s[1..s.len() - 1],
        _ => s,
    }
}

/// setraddrport (devip.c:885-903): `addr!port[!r]` — no '!' →
/// "malformed address"; bad address → Ebadip.  The bracketed form
/// `[addr]!port[!r]` is also valid; the final flag records bracket use.
fn parse_raddrport(s: &[u8]) -> Result<([u8; 16], u16, bool, bool)> {
    let (text, rest, bracketed) = if s.first() == Some(&b'[') {
        let close = s.iter().position(|&b| b == b']').ok_or("bad ip address syntax")?;
        if s.get(close + 1) != Some(&b'!') {
            return Err("malformed address");
        }
        (&s[1..close], &s[close + 2..], true)
    } else {
        let i = s.iter().position(|&b| b == b'!').ok_or("malformed address")?;
        (&s[..i], &s[i + 1..], false)
    };
    let addr = parse_ip(text).ok_or("bad ip address syntax")?;
    let (port_s, flag_s) = match rest.iter().position(|&b| b == b'!') {
        Some(j) => (&rest[..j], Some(&rest[j + 1..])),
        None => (rest, None),
    };
    let port = atoi(port_s) as u16;
    let restricted = flag_s.is_some_and(|f| f.contains(&b'r'));
    Ok((addr, port, restricted, bracketed))
}

/// The smoltcp form of a devip address: a v4-mapped one is v4, anything
/// else v6.
pub(crate) fn ip_of(a: &[u8; 16]) -> IpAddress {
    match v4_of(a) {
        Some(v4) => IpAddress::Ipv4(Ipv4Address::from(v4)),
        None => IpAddress::Ipv6(Ipv6Address::from(*a)),
    }
}

/// The devip 16-byte form of a smoltcp address: v4 mapped under the
/// v4prefix, v6 as it is.
pub(crate) fn ip16(addr: &IpAddress) -> [u8; 16] {
    match addr {
        IpAddress::Ipv4(v4) => v4prefix_of(&v4.octets()),
        IpAddress::Ipv6(v6) => v6.octets(),
    }
}

/// A recorded local address as the socket's own: none for IPnoaddr and
/// for the unspecified address of either family (smoltcp picks the
/// source then, and errors on an unspecified Some).
fn local_of(laddr: &[u8; 16]) -> Option<IpAddress> {
    let ip = ip_of(laddr);
    (laddr != &IP_NOADDR && !ip.is_unspecified()).then_some(ip)
}

/// Is the address multicast (v4 224/4 or v6 ff00/8)?
fn is_multicast(a: &[u8; 16]) -> bool {
    if let Some(b) = v4_of(a) {
        return (b[0] & 0xf0) == 0xe0;
    }
    a[0] == 0xff
}

// ---------------------------------------------------------------------------
// icmp: socket creation (connect/announce), data read/write, status, stats.
// ---------------------------------------------------------------------------

/// ICMP packet buffers have eight metadata slots sharing 64 KiB of payload.
const ICMP_RX_META: usize = 8;
const ICMP_BUF: usize = 64 * 1024;

/// The per-proto connect: create the proto's smoltcp socket bound to
/// the conv's local endpoint with hop limit = conv.ttl (255 default —
/// §12.8: smoltcp's 64 default must never leak).  tcp's connect is the
/// P-K BLOCKING bridge (contract §4): the socket connects, then the write
/// blocks on the waker until Established → Connected / Closed-mid-SYN →
/// Econrefused / the bridge deadline → Etimedout.
fn connect_proto(p: Proto, id: usize) -> Result<()> {
    match p {
        Proto::Icmp | Proto::Icmp6 => {
            let (laddr, lport, ttl, raddr) = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                let c = &t.table(p)[id];
                (c.laddr, c.lport, c.ttl, c.raddr)
            };
            let sel = select_core(&laddr, &raddr);
            // The icmp socket is dual-family (the destination's family
            // selects v4/v6 at dispatch) — icmp AND icmpv6 convs build
            // the identical shape (Ident(lport), hop limit 255).
            let mut s = icmp::Socket::new(
                PacketBuffer::new(alloc::vec![PacketMetadata::EMPTY; ICMP_RX_META], alloc::vec![0; ICMP_BUF]),
                PacketBuffer::new(alloc::vec![PacketMetadata::EMPTY; ICMP_RX_META], alloc::vec![0; ICMP_BUF]),
            );
            s.bind(icmp::Endpoint::Ident(lport)).map_err(|_| "connection in use")?;
            if ttl > 0 && ttl <= 255 {
                s.set_hop_limit(Some(ttl as u8));
            }
            let h = {
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                let core = g.core_mut(sel).ok_or("devip: no bound medium")?;
                core.sockets.add(s)
            };
            {
                let node = LockNode::new();
                let mut t = conv::TABLES.lock(&node);
                t.table_mut(p)[id].sock = Some(h);
                t.table_mut(p)[id].sel = sel;
            }
            Ok(())
        }
        Proto::Udp => {
            let (laddr, lport, raddr, ttl, ifindex) = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                let c = &t.table(p)[id];
                (c.laddr, c.lport, c.raddr, c.ttl, c.ifindex)
            };
            let targets = if raddr == super::IP_NOADDR {
                announce_targets(&laddr, ifindex)
            } else {
                alloc::vec![select_core_scoped(&laddr, &raddr, ifindex)]
            };
            let mut sockets: Vec<(stack::CoreSel, smoltcp::iface::SocketHandle)> = Vec::new();
            for &sel in &targets {
                let s = udp_socket(laddr, lport, ttl)?;
                let added = {
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    match g.core_mut(sel) {
                        Some(core) => Some(core.sockets.add(s)),
                        None => None,
                    }
                };
                match added {
                    Some(h) => sockets.push((sel, h)),
                    None => {
                        for (esel, h) in sockets {
                            let node = LockNode::new();
                            let mut g = stack::STACK.lock(&node);
                            if let Some(core) = g.core_mut(esel) {
                                core.sockets.remove(h);
                            }
                        }
                        return Err("devip: no bound medium");
                    }
                }
            }
            let Some((primary_sel, primary_h)) = sockets.first().copied() else {
                return Err("devip: no bound medium");
            };
            let extras = sockets[1..].to_vec();
            {
                let node = LockNode::new();
                let mut t = conv::TABLES.lock(&node);
                t.table_mut(p)[id].sock = Some(primary_h);
                t.table_mut(p)[id].sel = primary_sel;
                t.table_mut(p)[id].extra_socks = extras;
            }
            Ok(())
        }
        Proto::Tcp => {
            let (laddr, lport, raddr, rport, ttl) = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                let c = &t.table(p)[id];
                (c.laddr, c.lport, c.raddr, c.rport, c.ttl)
            };
            let sel = select_core(&laddr, &raddr);
            let mut s = tcp_socket(ttl);
            {
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                let core = g.core_mut(sel).ok_or("devip: no bound medium")?;
                // Pass None for source selection. An explicit unspecified
                // address would cause smoltcp to return Unaddressable.
                let local = IpListenEndpoint { addr: local_of(&laddr), port: lport };
                let remote = IpEndpoint { addr: ip_of(&raddr), port: rport };
                s.connect(core.iface.context(), remote, local).map_err(|e| match e {
                    tcp::ConnectError::InvalidState => "connection in use",
                    // Remote port 0 / unspecified remote / no source
                    // address: the donor's observable outcome for those
                    // inputs is a SYN that never resolves → Etimedout.
                    tcp::ConnectError::Unaddressable => "connection timed out",
                })?;
                // This connection takes its four-tuple over from any
                // lingering socket that still holds it
                // (`tcp_evict_lingering`).
                let evicted = tcp_evict_lingering(core, local.addr, lport, &remote.addr, rport);
                if evicted != 0 {
                    super::netlog::netlog_dbg!(
                        super::netlog::LOG_TCP,
                        "devip: tcp {id} connect took its four-tuple over from {evicted} lingering socket(s)"
                    );
                }
                let h = core.sockets.add(s);
                drop(g);
                let node = LockNode::new();
                let mut t = conv::TABLES.lock(&node);
                t.table_mut(p)[id].sock = Some(h);
                t.table_mut(p)[id].sel = sel;
            }
            TCP_STATS[TCPSTAT_ACTIVE_OPENS].fetch_add(1, Ordering::Relaxed);
            // P-K: block until the handshake resolves (tcp.c's
            // connectctlmsg sleep on c->cr until Connected/failed).
            tcp_connect_wait(id)
        }
        _ => Err("connect not supported"),
    }
}

/// Remove lingering sockets that match either direction of a reused
/// four-tuple. `lport_in_use` checks conversations, so it cannot see
/// sockets retained for the close handshake after `conv_close`. smoltcp
/// delivers to the first matching socket, which could swallow the new
/// SYN or its reply. Remove without aborting to avoid injecting an RST
/// into the new connection.
/// The local address is compared only when the conv recorded one (smoltcp
/// picks the source otherwise).  Returns how many left.  Caller holds the
/// STACK lock of the core the new socket's `sel` names.
fn tcp_evict_lingering(
    core: &mut stack::StackCore,
    laddr: Option<IpAddress>,
    lport: u16,
    raddr: &IpAddress,
    rport: u16,
) -> usize {
    let mut evicted = 0;
    let mut i = 0;
    while i < core.linger.len() {
        let h = core.linger[i];
        let s = core.sockets.get::<tcp::Socket>(h);
        let same = s.local_endpoint().zip(s.remote_endpoint()).is_some_and(|(l, r)| {
            let is_local = |a: IpAddress| laddr.is_none_or(|x| x == a);
            (l.port == lport && is_local(l.addr) && r.addr == *raddr && r.port == rport)
                || (r.port == lport && is_local(r.addr) && l.addr == *raddr && l.port == rport)
        });
        if same {
            core.sockets.remove(h);
            core.linger.swap_remove(i);
            evicted += 1;
        } else {
            i += 1;
        }
    }
    evicted
}

/// The demux entry (contract §12.4's address-class demux): 127/8 and
/// ::1 → the loopback core; everything else → the ether core when bound,
/// else the loopback core. The conv records the
/// pick; every later conv op reads it back (a conv's socket handle is
/// valid only in its OWN core's SocketSet).
fn demux_addr(addr: &[u8; 16]) -> stack::CoreSel {
    let node = LockNode::new();
    let g = stack::STACK.lock(&node);
    g.demux(addr)
}

fn is_unspecified_devip(a: &[u8; 16]) -> bool {
    a == &IP_NOADDR || (is_v4(a) && v4_of(a) == Some([0, 0, 0, 0]))
}

/// Pick the conv's core: an explicit local address selects the interface
/// owning it; otherwise the remote (or local for a wildcard announce)
/// follows the route table and deterministic interface policy.
fn select_core(laddr: &[u8; 16], raddr: &[u8; 16]) -> stack::CoreSel {
    if stack::is_loopback_class(raddr) {
        return stack::CoreSel::Loopback;
    }
    if !is_unspecified_devip(laddr) {
        if let Some(sel) = super::ipifc::core_for_local(laddr) {
            return sel;
        }
    }
    if !is_unspecified_devip(raddr) {
        demux_addr(raddr)
    } else {
        demux_addr(laddr)
    }
}

fn select_core_scoped(
    laddr: &[u8; 16],
    raddr: &[u8; 16],
    ifindex: Option<usize>,
) -> stack::CoreSel {
    match ifindex {
        Some(index) => stack::CoreSel::Ether(index),
        None => select_core(laddr, raddr),
    }
}

/// Wildcard announce targets: every bound Ethernet interface in
/// deterministic interface-priority order; loopback when no Ethernet
/// interface is bound. An explicit interface or local address selects one core.
fn announce_targets(laddr: &[u8; 16], ifindex: Option<usize>) -> Vec<stack::CoreSel> {
    if let Some(index) = ifindex {
        return alloc::vec![stack::CoreSel::Ether(index)];
    }
    if !is_unspecified_devip(laddr) {
        return alloc::vec![select_core(laddr, &super::IP_NOADDR)];
    }
    let mut targets: Vec<(usize, stack::CoreSel)> = {
        let node = LockNode::new();
        let g = stack::STACK.lock(&node);
        g.ethers_targets()
    };
    if targets.is_empty() {
        return alloc::vec![stack::CoreSel::Loopback];
    }
    targets.sort_by_key(|(i, _)| super::route::iface_priority(*i));
    targets.into_iter().map(|(_, sel)| sel).collect()
}

/// The per-proto announce.  tcp's announce builds the ACCEPT POOL
/// (contract §12.3: 128 listening sockets — smoltcp has no listen
/// backlog, so devip's Maxincall maps onto the pool).
fn announce_proto(p: Proto, id: usize) -> Result<()> {
    match p {
        Proto::Icmp | Proto::Icmp6 => connect_proto(p, id), // icmp/icmpv6 announce = the same socket bind (icmp.c's Fsstdannounce + Fsconnected)
        Proto::Udp => connect_proto(p, id),  // udp announce = the same socket bind (udp.c's Fsstdannounce shape)
        Proto::Tcp => {
            let (lport, laddr) = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                (t.table(p)[id].lport, t.table(p)[id].laddr)
            };
            let targets = announce_targets(&laddr, None);
            let mut pools: Vec<stack::AcceptPool> = Vec::new();
            for &sel in &targets {
                match stack::AcceptPool::announce(stack::ACCEPT_POOL_DEPTH, lport, sel) {
                    Ok(pool) => pools.push(pool),
                    Err(e) => {
                        for pool in pools {
                            pool.teardown();
                        }
                        return Err(e);
                    }
                }
            }
            let Some(primary_sel) = pools.first().map(|p| p.sel()) else {
                return Err("devip: no bound medium");
            };
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            t.table_mut(p)[id].pools = pools;
            t.table_mut(p)[id].sel = primary_sel;
            Ok(())
        }
        _ => Err("announce not supported"),
    }
}

/// Hop-limit application helper (the ttl ctl on a live socket).
fn apply_hop_limit(core: &mut stack::StackCore, p: Proto, h: smoltcp::iface::SocketHandle, v: u8) {
    match p {
        Proto::Icmp | Proto::Icmp6 => {
            core.sockets.get_mut::<icmp::Socket>(h).set_hop_limit(Some(v));
        }
        Proto::Udp => {
            core.sockets.get_mut::<udp::Socket>(h).set_hop_limit(Some(v));
        }
        Proto::Tcp => {
            core.sockets.get_mut::<tcp::Socket>(h).set_hop_limit(Some(v));
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// The icmp data path
// ---------------------------------------------------------------------------

/// The data-file write (icmpkick, icmp.c:164-191): the user's buffer is
/// the full IPv4-packet-shaped block — a 20-byte header area the kernel
/// overwrites, then the ICMP message.  We extract the message, overwrite
/// its ident with the conv's lport, zero the checksum field (smoltcp
/// recomputes at emit), and send to the conv's recorded raddr.
///
/// The donor silently DROPS a short write (`blocklen < ICMP_IPSIZE +
/// ICMP_HDRSIZE` → freeblist, return) — the write itself succeeds.  We
/// replicate that (counted via HlenErrs, never silent).
pub(crate) fn icmp_write_data(id: usize, buf: &[u8]) -> Result<u64> {
    // Drop unregisters this waiter on every exit path.
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let n = buf.len();
    if n < 20 + 8 {
        HLEN_ERRS.fetch_add(1, Ordering::Relaxed);
        return Ok(n as u64);
    }
    let (sock, raddr, lport, sel) = {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        let c = &t.table(Proto::Icmp)[id];
        (c.sock, c.raddr, c.lport, c.sel)
    };
    let Some(h) = sock else {
        // Never-connected conv: the donor's qwrite lands in the queue
        // and ipoput4 drops the unroutable packet — fire-and-forget.
        // Counted, never an error (the donor's write returns n).
        LEN_ERRS.fetch_add(1, Ordering::Relaxed);
        return Ok(n as u64);
    };
    let Some(dst) = v4_of(&raddr).map(Ipv4Address::from) else {
        // IPv6 destinations use icmpv6.
        LEN_ERRS.fetch_add(1, Ordering::Relaxed);
        return Ok(n as u64);
    };
    let mut msg = alloc::vec![0u8; n - 20];
    msg.copy_from_slice(&buf[20..]);
    // icmpkick: hnputs(p->icmpid, c->lport) — the kernel OVERWRITES the
    // packet's ident; memset cksum (smoltcp recomputes at emit).
    msg[4] = (lport >> 8) as u8;
    msg[5] = (lport & 0xff) as u8;
    msg[2] = 0;
    msg[3] = 0;
    // The permanent-full arm: a message larger than the socket's TX
    // payload buffer can NEVER enqueue (PacketBuffer::enqueue's
    // capacity arm returns Full forever) — error it now (the donor's
    // Etoobig string) instead of treating it as transient pressure:
    // on a quiet connection nothing is ever enqueued, no send-waker
    // ever fires, and the block loop below would wedge the writer.
    if msg.len() > ICMP_BUF {
        return Err("read or write too large");
    }
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        let send_res = {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            let Some(core) = g.core_mut(sel) else { return Err("devip: no bound medium") };
            let s = core.sockets.get_mut::<icmp::Socket>(h);
            s.send_slice(&msg, IpAddress::Ipv4(dst))
        };
        match send_res {
            Ok(()) => break,
            // A permanent failure smoltcp 0.14 collapses into the same
            // SendError surface as the transient full: the destination
            // is unspecified (a v4-mapped 0.0.0.0 raddr).  Error out —
            // blocking here waits on a wake that can never come.
            Err(icmp::SendError::Unaddressable) => return Err("devip: unaddressable endpoint"),
            // TX buffer full (transient — the oversize arm is guarded
            // above): block until the drive frees space
            // (register → drop → block — wakeup-loss-free per the
            // seam's IRQ-masked-syscall invariant).
            Err(icmp::SendError::BufferFull) => {
                if hooks.is_none() {
                    hooks = Some(stack::hooks()?);
                }
                let hks = hooks.unwrap();
                let pid = (hks.current)();
                {
                    let node = LockNode::new();
                    let mut t = conv::TABLES.lock(&node);
                    t.table_mut(Proto::Icmp)[id].waiters.register(pid);
                }
                stack::register_net_waiter(pid);
                let mut sent = false;
                {
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    if let Some(core) = g.core_mut(sel) {
                        super::ICMP_TX_SLOTS[id].arm(pid, stack::conv_key(Proto::Icmp, id));
                        let s = core.sockets.get_mut::<icmp::Socket>(h);
                        s.register_send_waker(&crate::devip_waker::waker_for(
                            &super::ICMP_TX_SLOTS[id],
                        ));
                        // The question is the send itself, under the waker's lock (THE BLOCK SHAPE).
                        sent = s.send_slice(&msg, IpAddress::Ipv4(dst)).is_ok();
                    }
                }
                stack::drive_stack();
                if sent {
                    break;
                }
                (hks.block)();
            }
        }
    }
    OUT_MSGS.fetch_add(1, Ordering::Relaxed);
    let ty = msg[0];
    if (ty as usize) < 19 {
        TYPE_OUT[ty as usize].fetch_add(1, Ordering::Relaxed);
    }
    // Drive synchronous loopback before returning.
    stack::drive_stack();
    Ok(n as u64)
}

/// The data-file read (the donor's `qread(c->rq)` — Qmsg
/// datagram-at-once: a short buffer DISCARDS the excess, never splits a
/// datagram).  The delivered block is the full IPv4-packet shape: the
/// 20-byte header area (synthesized — smoltcp's icmp socket is
/// payload-level) + the ICMP message.  Blocks per the seam's
/// register → drop → block shape; a wake is always followed by a
/// `can_recv` re-check (spurious-wake discipline, P-C).
pub(crate) fn icmp_read_data(id: usize, buf: &mut [u8]) -> Result<u64> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Icmp)[id];
            if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    let s = core.sockets.get_mut::<icmp::Socket>(h);
                    if s.can_recv() {
                        let Ok((pkt, remote)) = s.recv() else {
                            drop(g);
                            continue;
                        };
                        let n = synthesize_v4_packet(pkt, &remote, c.laddr, c.ttl, buf);
                        IN_MSGS.fetch_add(1, Ordering::Relaxed);
                        let ty = pkt.first().copied().unwrap_or(0) as usize;
                        if ty < 19 {
                            TYPE_IN[ty].fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(n as u64);
                    }
                }
            }
        }
        // Flush pending loopback work before blocking.
        stack::drive_stack();
        let mut ready = false;
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Icmp)[id];
            let has_data = if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                match g.core_ref(sel) {
                    Some(core) => core.sockets.get::<icmp::Socket>(h).can_recv(),
                    None => false,
                }
            } else {
                false
            };
            if has_data {
                continue;
            }
            // Register, drop, block (devpipe's wakeup-loss-free shape).
            if hooks.is_none() {
                hooks = Some(stack::hooks()?);
            }
            // The donor's notepending pre-check (qread's sleep): a
            // queued note interrupts the read — post_note READIED us
            // (proc.rs push_note), so reaching the block arm again
            // with a pending note means nothing else will.
            if (hooks.as_ref().unwrap().note_pending)() {
                return Err("interrupted");
            }
            let hks = hooks.unwrap();
            let pid = (hks.current)();
            c.waiters.register(pid);
            stack::register_net_waiter(pid);
            if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    super::ICMP_RX_SLOTS[id].arm(pid, stack::conv_key(Proto::Icmp, id));
                    let s = core.sockets.get_mut::<icmp::Socket>(h);
                    s.register_recv_waker(&crate::devip_waker::waker_for(
                        &super::ICMP_RX_SLOTS[id],
                    ));
                    // The question, under the waker's own lock (THE BLOCK SHAPE).
                    ready = s.can_recv();
                }
            }
        }
        if !ready {
            (hooks.unwrap().block)();
        }
    }
}

/// Synthesize the 20-byte IPv4 header area + the ICMP message into the
/// reader's buffer (Qmsg truncation: a short buffer discards the
/// excess).  The ttl field carries the conv's configured ttl — smoltcp
/// exposes no received-hop-limit on the icmp recv metadata, a recorded
/// mapping corner (ping prints it cosmetically).
fn synthesize_v4_packet(pkt: &[u8], remote: &IpAddress, laddr: [u8; 16], ttl: u32, buf: &mut [u8]) -> usize {
    let total = 20 + pkt.len();
    let n = total.min(buf.len());
    if n == 0 {
        return 0;
    }
    let mut hdr = [0u8; 20];
    hdr[0] = 0x45; // vihl: v4, 20-byte header
    hdr[1] = 0; // tos
    let tl = (total as u16).to_be_bytes();
    hdr[2] = tl[0];
    hdr[3] = tl[1];
    // id/frag: 0
    hdr[8] = ttl.min(255) as u8;
    hdr[9] = 1; // proto: ICMP
    // header cksum: 0 (nothing in the guest validates the synthesized
    // area's checksum — ping reads ttl only).
    if let IpAddress::Ipv4(r) = remote {
        hdr[12..16].copy_from_slice(&r.octets());
    }
    if let Some(l) = v4_of(&laddr) {
        hdr[16..20].copy_from_slice(&l);
    }
    let hcpy = n.min(20);
    buf[..hcpy].copy_from_slice(&hdr[..hcpy]);
    if n > 20 {
        let rest = n - 20;
        buf[20..n].copy_from_slice(&pkt[..rest]);
    }
    n
}

// ---------------------------------------------------------------------------
// Per-file content: status / stats / local / remote.
// ---------------------------------------------------------------------------

/// The conv's status line (icmpstate, icmp.c:128-137):
/// `"Datagram qin %d qout %d\n"` — the queue byte counts read live from
/// the socket (0 for a socket-less conv).  tcp's line is the contract's
/// §5.2 format (tcpstate, tcp.c:493-509) — tcp_status builds it.
pub(crate) fn status(p: Proto, id: usize) -> Vec<u8> {
    if p == Proto::Tcp {
        return tcp_status(id);
    }
    let (qin, qout) = {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        let c = &t.table(p)[id];
        let socks = c.sockets();
        if socks.is_empty() {
            // A socket-less udp conv (a spawned incoming call) reports
            // its devip-side queue depth.
            if p == Proto::Udp {
                (c.dataq.iter().map(|m| m.len()).sum(), 0)
            } else {
                (0, 0)
            }
        } else {
            let mut qin = 0usize;
            let mut qout = 0usize;
            let node = LockNode::new();
            let g = stack::STACK.lock(&node);
            for (sel, h) in socks {
                if let Some(core) = g.core_ref(sel) {
                    match p {
                        Proto::Icmp | Proto::Icmp6 => {
                            let s = core.sockets.get::<icmp::Socket>(h);
                            qin += s.recv_queue();
                            qout += s.send_queue();
                        }
                        Proto::Udp => {
                            let s = core.sockets.get::<udp::Socket>(h);
                            qin += s.recv_queue();
                            qout += s.send_queue();
                        }
                        _ => {}
                    }
                }
            }
            (qin, qout)
        }
    };
    let head: &[u8] = match p {
        Proto::Icmp | Proto::Icmp6 => b"Datagram",
        Proto::Udp => {
            // udpstate: `c->inuse ? "Open" : "Closed"` — a cloned,
            // announced or spawned conv is in use even before a socket.
            let node = LockNode::new();
            let t = conv::TABLES.lock(&node);
            if t.table(p)[id].inuse > 0 { b"Open" } else { b"Closed" }
        }
        _ => b"Datagram",
    };
    let mut out = Vec::new();
    out.extend_from_slice(head);
    out.extend_from_slice(b" qin ");
    out.extend_from_slice(&dec(qin as u64));
    out.extend_from_slice(b" qout ");
    out.extend_from_slice(&dec(qout as u64));
    out.push(b'\n');
    out
}

/// The `%I!%d\n` local/remote reads (devip.c:648-671's default arm).
pub(crate) fn local_remote(p: Proto, id: usize, local: bool) -> Vec<u8> {
    let node = LockNode::new();
    let t = conv::TABLES.lock(&node);
    let c = &t.table(p)[id];
    let (addr, port) = if local { (c.laddr, c.lport) } else { (c.raddr, c.rport) };
    let mut out = format_ip(&addr);
    out.push(b'!');
    out.extend_from_slice(&dec(u64::from(port)));
    out.push(b'\n');
    out
}

/// The icmp stats file (icmpstats, icmp.c:450-469): the six tagged
/// lines, then the per-type in/out lines (named where icmpnames has an
/// entry, numeric otherwise).
pub(crate) fn icmp_stats() -> Vec<u8> {
    let mut out = Vec::new();
    let mut line = |key: &[u8], val: u64| {
        out.extend_from_slice(key);
        out.extend_from_slice(b": ");
        out.extend_from_slice(&dec(val));
        out.push(b'\n');
    };
    line(b"InMsgs", IN_MSGS.load(Ordering::Relaxed));
    line(b"InErrors", IN_ERRORS.load(Ordering::Relaxed));
    line(b"OutMsgs", OUT_MSGS.load(Ordering::Relaxed));
    line(b"CsumErrs", CSUM_ERRS.load(Ordering::Relaxed));
    line(b"LenErrs", LEN_ERRS.load(Ordering::Relaxed));
    line(b"HlenErrs", HLEN_ERRS.load(Ordering::Relaxed));
    for (i, name) in ICMP_NAMES.iter().enumerate() {
        let i64v = |c: &AtomicU64| c.load(Ordering::Relaxed);
        match name {
            Some(n) => {
                out.extend_from_slice(n);
            }
            None => {
                out.extend_from_slice(&dec(i as u64));
            }
        }
        out.extend_from_slice(b": ");
        out.extend_from_slice(&dec(i64v(&TYPE_IN[i])));
        out.push(b' ');
        out.extend_from_slice(&dec(i64v(&TYPE_OUT[i])));
        out.push(b'\n');
    }
    out
}

/// Decimal ASCII, no padding (the devproc dec idiom).
pub(crate) fn dec(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if v == 0 {
        out.push(b'0');
    }
    while v > 0 {
        out.insert(0, b'0' + (v % 10) as u8);
        v /= 10;
    }
    out
}

// ---------------------------------------------------------------------------
// udp (contract §6): the file-exact udp module — headers mode (the
// 52-byte Udphdr prefix), the Fsnewcall spawn/demux machine, Qmsg
// datagram-at-once reads, the advise hangup, and the four-field stats.
//
// THE RX MODEL: an announced conv's smoltcp socket receives every
// datagram for its port (smoltcp demuxes by dst port/addr, first match —
// it has no per-REMOTE demux).  Headers-mode convs read the socket
// directly, prefix-synthesizing at delivery.  Non-headers announced
// convs never carry data themselves (the donor shape): udp_rx_drain
// moves their datagrams into per-conv queues — an existing spawned conv
// of the same quad, else a fresh Fsnewcall spawn.  Spawned convs read
// their own dataq (draining the announcer's socket first).  Connected
// (client) convs read their own socket directly — a reply to the
// client's unique local port never touches the announced socket.
// ---------------------------------------------------------------------------

/// UDP packet buffers have eight metadata slots sharing 64 KiB of payload.
const UDP_RX_META: usize = 8;
const UDP_BUF: usize = 64 * 1024;

/// The udp stats counters (contract §6.3's four tagged lines —
/// bridge-maintained per P-M; smoltcp exposes none).  NoPorts/InErrors
/// are structurally still this era: smoltcp's IP demux answers
/// no-socket datagrams with its own ICMP port-unreachable (never
/// surfaced to us) and drops malformed frames below the socket layer —
/// the counters exist and move where the bridge can observe the event
/// (InErrors counts dropped-at-the-boundary writes/reads).
static UDP_IN: AtomicU64 = AtomicU64::new(0);
static UDP_NO_PORTS: AtomicU64 = AtomicU64::new(0);
static UDP_IN_ERRS: AtomicU64 = AtomicU64::new(0);
static UDP_OUT: AtomicU64 = AtomicU64::new(0);

/// Create the conv's smoltcp udp socket bound to (laddr, lport) with
/// hop limit = conv.ttl (255 default — §12.8: smoltcp's 64 default must
/// never leak).  Quad-exact RX where the local address is known (the
/// donor's conv matching); IP_NOADDR binds any (the announce shape).
fn udp_socket(laddr: [u8; 16], lport: u16, ttl: u32) -> Result<udp::Socket<'static>> {
    let mut s = udp::Socket::new(
        PacketBuffer::new(alloc::vec![PacketMetadata::EMPTY; UDP_RX_META], alloc::vec![0; UDP_BUF]),
        PacketBuffer::new(alloc::vec![PacketMetadata::EMPTY; UDP_RX_META], alloc::vec![0; UDP_BUF]),
    );
    // A v4-mapped local binds v4, a v6 one v6.
    s.bind(IpListenEndpoint { addr: local_of(&laddr), port: lport })
        .map_err(|_| "connection in use")?;
    if ttl > 0 && ttl <= 255 {
        s.set_hop_limit(Some(ttl as u8));
    }
    Ok(s)
}

fn udp_interface_index(text: &[u8]) -> Option<usize> {
    let digits = text.strip_prefix(b"ether")?;
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    digits.iter().try_fold(0usize, |value, digit| {
        value.checked_mul(10)?.checked_add(usize::from(*digit - b'0'))
    })
}

/// udp's own ctl verbs: `headers` enables the 52-byte prefix mode and
/// `interface etherN` scopes a subsequent connect/announce to one NIC.
fn udp_ctl(id: usize, verb: &[u8], args: &[&[u8]]) -> Result<()> {
    match verb {
        b"headers" if args.is_empty() => {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            t.table_mut(Proto::Udp)[id].headers = 7;
            Ok(())
        }
        b"interface" if args.len() == 1 => {
            let index = udp_interface_index(args[0]).ok_or("bad interface")?;
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Udp)[id];
            if c.state != conv::ConvState::Idle {
                return Err("connection in use");
            }
            if !stack::ether_bound_if(index) {
                return Err("devip: no bound medium");
            }
            c.ifindex = Some(index);
            Ok(())
        }
        _ => Err("unknown control request"),
    }
}

/// One probe of the conv's readable state: the spawn-drain first, then
/// the queue leg (spawned convs), then the direct-socket leg (connected
/// convs + headers-mode announced convs).  Ok(Some(n)) = delivered
/// (Qmsg datagram-at-once: a short buffer DISCARDS the excess);
/// Ok(None) = nothing readable; Err = the advise hangup.
pub(crate) fn udp_try_recv(id: usize, buf: &mut [u8]) -> Result<Option<u64>> {
    // Move socket-staged datagrams into the conv queues first (the
    // Fsnewcall spawn/demux lives in the drain; a no-op when nothing is
    // pending).
    udp_rx_drain();
    let node = LockNode::new();
    let mut t = conv::TABLES.lock(&node);
    let (direct, socks, headers, laddr, lport) = {
        let c = &mut t.table_mut(Proto::Udp)[id];
        if c.hangup.is_some() {
            return Err("udp: hangup on advise");
        }
        // The spawned conv's queue leg: datagrams the drain moved here
        // (payload only — the spawn's quad is the conv's recorded
        // raddr/rport).
        if let Some(msg) = c.dataq.pop_front() {
            let n = msg.len().min(buf.len());
            buf[..n].copy_from_slice(&msg[..n]);
            return Ok(Some(n as u64));
        }
        (c.announcer.is_none(), c.sockets(), c.headers == 7, c.laddr, c.lport)
    };
    // The direct-socket leg: recv from the conv's own sockets.
    if direct {
        for (sel, h) in socks {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                let s = core.sockets.get_mut::<udp::Socket>(h);
                if s.can_recv() {
                    if let Ok((pkt, meta)) = s.recv() {
                        let n = if headers {
                            synthesize_udphdr(pkt, &meta, laddr, lport, buf)
                        } else {
                            let n = pkt.len().min(buf.len());
                            buf[..n].copy_from_slice(&pkt[..n]);
                            n
                        };
                        UDP_IN.fetch_add(1, Ordering::Relaxed);
                        return Ok(Some(n as u64));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// The udp data read (the donor's `qread(c->rq)`): probe → drive →
/// re-probe → register/arm → block, re-checking on every wake
/// (spurious wakes are allowed). Drive before parking so pending
/// loopback traffic reaches the destination socket and fires its waker.
pub(crate) fn udp_read_data(id: usize, buf: &mut [u8]) -> Result<u64> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        if let Some(n) = udp_try_recv(id, buf)? {
            return Ok(n);
        }
        // Flush pending loopback work before blocking, then re-probe.
        stack::drive_stack();
        if let Some(n) = udp_try_recv(id, buf)? {
            return Ok(n);
        }
        // Nothing to read: register, drop, block (devpipe's
        // wakeup-loss-free shape).  The recv waker arms the socket that
        // FEEDS this conv — a spawned conv's datagrams arrive on its
        // announcer's socket.
        if hooks.is_none() {
            hooks = Some(stack::hooks()?);
        }
        // A queued note interrupts the read (qread's notepending check),
        // as on the icmp and tcp paths.
        if (hooks.as_ref().unwrap().note_pending)() {
            return Err("interrupted");
        }
        let mut ready;
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let hks = hooks.unwrap();
            let pid = (hks.current)();
            // THE BLOCK SHAPE, asked under this one table lock: is a
            // datagram this conv's already — a drain on another CPU may
            // have queued one since the loop's last look — or waiting on
            // the socket(s) that feed it?
            let (own_socks, announcer, own_sel, queued) = {
                let c = &mut t.table_mut(Proto::Udp)[id];
                c.waiters.register(pid);
                (c.sockets(), c.announcer, c.sel, !c.dataq.is_empty())
            };
            stack::register_net_waiter(pid);
            let (feeds, drainable) = match announcer {
                Some(aid) => {
                    let a = &t.table(Proto::Udp)[aid];
                    let feeds: Vec<_> = a
                        .sockets()
                        .into_iter()
                        .filter(|(s, _)| *s == own_sel)
                        .collect();
                    (
                        if feeds.is_empty() { a.sockets() } else { feeds },
                        a.state == conv::ConvState::Announced && a.headers == 0,
                    )
                }
                None => (own_socks, true),
            };
            ready = queued;
            if !feeds.is_empty() {
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                for (feed_sel, h) in feeds {
                    if let Some(core) = g.core_mut(feed_sel) {
                        super::UDP_RX_SLOTS[id].arm(pid, stack::conv_key(Proto::Udp, id));
                        let s = core.sockets.get_mut::<udp::Socket>(h);
                        s.register_recv_waker(&crate::devip_waker::waker_for(
                            &super::UDP_RX_SLOTS[id],
                        ));
                        ready = ready || (drainable && s.can_recv());
                    }
                }
            }
        }
        if !ready {
            (hooks.unwrap().block)();
        }
    }
}

/// Synthesize the 52-byte Udphdr prefix + the payload into the reader's
/// buffer (contract §6.2: raddr[16] laddr[16] ifcaddr[16] rport[2]
/// lport[2]; v4 mapped into v6 form per the v4prefix model; ports
/// big-endian).  Qmsg truncation: a short buffer discards the excess.
/// laddr is the conv's recorded local when set, else the packet's
/// receiving address. `ifcaddr` always uses the packet metadata's
/// local address, falling back to `IP_NOADDR` when absent.
fn synthesize_udphdr(
    pkt: &[u8],
    meta: &udp::UdpMetadata,
    laddr: [u8; 16],
    lport: u16,
    buf: &mut [u8],
) -> usize {
    let total = 52 + pkt.len();
    let n = total.min(buf.len());
    if n == 0 {
        return 0;
    }
    let mut hdr = [0u8; 52];
    // Sender address: v4-mapped or native v6.
    hdr[0..16].copy_from_slice(&ip16(&meta.endpoint.addr));
    // laddr: the packet's receiving address when the conv's is
    // unspecified (announce cleared it); the conv's recorded local
    // otherwise.
    let receiving = meta.local_address.as_ref().map(ip16).unwrap_or(IP_NOADDR);
    let local = if laddr == IP_NOADDR { receiving } else { laddr };
    hdr[16..32].copy_from_slice(&local);
    hdr[32..48].copy_from_slice(&receiving);
    hdr[48..50].copy_from_slice(&meta.endpoint.port.to_be_bytes());
    hdr[50..52].copy_from_slice(&lport.to_be_bytes());
    let hcpy = n.min(52);
    buf[..hcpy].copy_from_slice(&hdr[..hcpy]);
    if n > 52 {
        let rest = n - 52;
        buf[52..n].copy_from_slice(&pkt[..rest]);
    }
    n
}

/// The udp data write.  Connected mode: the conv's recorded quad.
/// Headers mode: the user's buffer carries the 52-byte Udphdr prefix —
/// raddr/rport from the prefix, the lport OVERRIDDEN by the conv's
/// announced port and a non-local user laddr overridden by the conv's
/// (the man/3/ip rule).  Spawned mode (a listen/accept conv — Connected
/// with a quad but no socket): the write rides the ANNOUNCER's socket
/// with the conv's quad as per-write metadata (the donor sends on such
/// convs; a dead/recycled announcer errors "udp: no socket on spawned
/// conv"). Use a local address of the destination's family; DHCP
/// preconfiguration permits an explicit unspecified source.
pub(crate) fn udp_write_data(id: usize, buf: &[u8]) -> Result<u64> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let n = buf.len();
    // (The conv's lport never appears here: the socket's bind pinned the
    // source port at connect/announce — the man's "the kernel overrides
    // the user-specified local port with the announced one" is thus
    // enforced by construction on every write.)
    let (own_socks, own_sel, raddr, rport, laddr, lport, headers, announcer, ifindex) = {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        let c = &t.table(Proto::Udp)[id];
        if c.hangup.is_some() {
            return Err("udp: hangup on advise");
        }
        (
            c.sockets(),
            c.sel,
            c.raddr,
            c.rport,
            c.laddr,
            c.lport,
            c.headers == 7,
            c.announcer,
            c.ifindex,
        )
    };
    let spawned = own_socks.is_empty();
    let candidates: Vec<(stack::CoreSel, smoltcp::iface::SocketHandle)> = if spawned {
        match announcer {
            Some(aid) => {
                let a = {
                    let node = LockNode::new();
                    let t = conv::TABLES.lock(&node);
                    let a = &t.table(Proto::Udp)[aid];
                    (a.sockets(), a.state, a.lport)
                };
                match a {
                    (socks, ConvState::Announced, aport) if aport == lport && !socks.is_empty() => {
                        socks
                    }
                    _ => return Err("udp: no socket on spawned conv"),
                }
            }
            None => {
                // Never-connected conv: the donor's qwrite queues the
                // packet and ipoput4 drops it unroutable — fire-and-forget
                // (the write succeeds).  Counted, never silent.
                UDP_IN_ERRS.fetch_add(1, Ordering::Relaxed);
                return Ok(n as u64);
            }
        }
    } else {
        own_socks
    };
    let (daddr16, dport, laddr16, payload): ([u8; 16], u16, [u8; 16], &[u8]) = if headers {
        if n < 52 {
            // A short headers-mode write can't carry a prefix — the
            // donor's short-write drop shape (the write succeeds).
            UDP_IN_ERRS.fetch_add(1, Ordering::Relaxed);
            return Ok(n as u64);
        }
        let mut ra = [0u8; 16];
        ra.copy_from_slice(&buf[0..16]);
        let mut la = [0u8; 16];
        la.copy_from_slice(&buf[16..32]);
        let rp = u16::from_be_bytes([buf[48], buf[49]]);
        // The man's override rule: the announced lport wins; a non-local
        // user laddr is replaced by the conv's.
        let la = if la == IP_NOADDR || !super::ipifc::ip_for_me(&la) { laddr } else { la };
        (ra, rp, la, &buf[52..])
    } else {
        (raddr, rport, laddr, buf)
    };
    let desired_sel = if spawned {
        own_sel
    } else {
        select_core_scoped(&laddr16, &daddr16, ifindex)
    };
    let (sel, h) = candidates
        .iter()
        .copied()
        .find(|(s, _)| *s == desired_sel)
        .unwrap_or(candidates[0]);
    // The permanent-full arm: a datagram larger than the socket's TX
    // payload buffer can NEVER enqueue (PacketBuffer::enqueue's capacity
    // arm returns Full forever) — error it now (the donor's Etoobig
    // string); treating it as transient wedges the writer on a quiet
    // connection (nothing enqueued, no send-waker fires, poll_at disarms).
    if payload.len() > UDP_BUF {
        return Err("read or write too large");
    }
    // The local address: the conv's recorded one when it is of the
    // destination's family, else the one find_localip picks for the remote.
    let dst = ip_of(&daddr16);
    let local = local_of(&laddr16)
        .filter(|l| l.version() == dst.version())
        .filter(|_| {
            ifindex.is_none() || super::ipifc::core_for_local(&laddr16) == Some(sel)
        })
        .or_else(|| {
            let selected = match ifindex {
                Some(index) => super::ipifc::find_local_ip_if(index, &daddr16),
                None => super::ipifc::find_local_ip(&daddr16),
            };
            local_of(&selected)
        });
    // With no configured address, smoltcp drops a send whose local_address
    // is None. The DHCP accept-all marker permits an explicit unspecified
    // source (0.0.0.0 or ::) only when the conversation has no local address
    // and address selection found none.
    let local = match local {
        Some(a) => Some(a),
        None if laddr16 == IP_NOADDR && super::selftab_acceptall() => {
            Some(if matches!(dst, IpAddress::Ipv4(_)) {
                IpAddress::Ipv4(Ipv4Address::UNSPECIFIED)
            } else {
                IpAddress::Ipv6(Ipv6Address::UNSPECIFIED)
            })
        }
        None => None,
    };
    let meta = udp::UdpMetadata {
        endpoint: IpEndpoint { addr: dst, port: dport },
        local_address: local,
        meta: smoltcp::phy::PacketMeta::default(),
    };
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        let send_res = {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            let Some(core) = g.core_mut(sel) else { return Err("devip: no bound medium") };
            let s = core.sockets.get_mut::<udp::Socket>(h);
            s.send_slice(payload, meta)
        };
        match send_res {
            Ok(()) => break,
            // A permanent failure smoltcp 0.14 collapses into the same
            // SendError surface as the transient full: the endpoint is
            // unspecified (a v4-mapped 0.0.0.0/port-0 quad).  Error out —
            // blocking here waits on a wake that can never come.
            Err(udp::SendError::Unaddressable) => return Err("devip: unaddressable endpoint"),
            // TX buffer full (transient — the oversize arm is guarded
            // above): block until the drive frees space
            // (register → drop → block — icmp_write_data's shape).
            Err(udp::SendError::BufferFull) => {
                if hooks.is_none() {
                    hooks = Some(stack::hooks()?);
                }
                let hks = hooks.unwrap();
                let pid = (hks.current)();
                {
                    let node = LockNode::new();
                    let mut t = conv::TABLES.lock(&node);
                    t.table_mut(Proto::Udp)[id].waiters.register(pid);
                }
                stack::register_net_waiter(pid);
                let mut sent = false;
                {
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    if let Some(core) = g.core_mut(sel) {
                        super::UDP_TX_SLOTS[id].arm(pid, stack::conv_key(Proto::Udp, id));
                        let s = core.sockets.get_mut::<udp::Socket>(h);
                        s.register_send_waker(&crate::devip_waker::waker_for(
                            &super::UDP_TX_SLOTS[id],
                        ));
                        // The question is the send itself, under the waker's lock (THE BLOCK SHAPE).
                        sent = s.send_slice(payload, meta).is_ok();
                    }
                }
                stack::drive_stack();
                if sent {
                    break;
                }
                (hks.block)();
            }
        }
    }
    UDP_OUT.fetch_add(1, Ordering::Relaxed);
    // Drive synchronous loopback before returning.
    stack::drive_stack();
    Ok(n as u64)
}

/// The udp RX drain: move datagrams staged in ANNOUNCED, non-headers
/// convs' sockets into the devip-side conv queues — delivered to the
/// existing spawned conv of the same remote quad, else to a fresh
/// Fsnewcall spawn (contract §6.2).  Headers-mode convs are skipped
/// (their reads recv from the socket directly); connected convs are
/// skipped (their socket is their own).  Runs at the top of every udp
/// read and the listen open's re-check loop.  Locking: TABLES → STACK
/// (the documented nesting); the wakes run AFTER the table guard drops
/// (netif's wake-after-drop discipline).  Never drives the stack (the
/// caller drives from the file operation).
pub(crate) fn udp_rx_drain() {
    let mut wakes: Vec<usize> = Vec::new();
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        for id in 0..conv::NCONV {
            let (state, headers, socks, laddr, lport) = {
                let c = &t.table(Proto::Udp)[id];
                (c.state, c.headers, c.sockets(), c.laddr, c.lport)
            };
            if state != conv::ConvState::Announced || headers != 0 {
                continue;
            }
            for (sel, h) in socks {
                loop {
                    // Pop one staged datagram (copy it out — the socket
                    // borrow ends with the cell guard).
                    let next = {
                        let node = LockNode::new();
                        let mut g = stack::STACK.lock(&node);
                        match g.core_mut(sel) {
                            Some(core) => {
                                let s = core.sockets.get_mut::<udp::Socket>(h);
                                if !s.can_recv() {
                                    None
                                } else {
                                    match s.recv() {
                                        Ok((pkt, meta)) => Some((pkt.to_vec(), meta)),
                                        Err(_) => None,
                                    }
                                }
                            }
                            None => None,
                        }
                    };
                    let Some((pkt, meta)) = next else { break };
                    UDP_IN.fetch_add(1, Ordering::Relaxed);
                    // Preserve the sender's IPv6 octets or map IPv4 into the same 16-byte field.
                    let raddr = ip16(&meta.endpoint.addr);
                    let rport = meta.endpoint.port;
                    let local16 = meta.local_address.as_ref().map(ip16).filter(|l| l != &IP_NOADDR).unwrap_or(laddr);
                    // Per-quad and per-interface demux: an existing
                    // spawned conv of this announcer with this quad?
                    let existing = t
                        .table(Proto::Udp)
                        .iter()
                        .enumerate()
                        .find(|(_, c)| {
                            c.inuse > 0
                                && c.announcer == Some(id)
                                && c.sel == sel
                                && c.raddr == raddr
                                && c.rport == rport
                        })
                        .map(|(i, _)| i);
                    let nid = match existing {
                        Some(nid) => nid,
                        None => {
                            let Some(nid) = conv::fs_new_call(
                                &mut t, Proto::Udp, id, sel, raddr, rport, local16, lport,
                            ) else {
                                // Drop the datagram when the incoming-call table is full.
                                break;
                            };
                            wakes.push(id); // the announcer's listenr wakes
                            nid
                        }
                    };
                    // Match the socket's datagram and byte limits. An unread
                    // conversation must not grow the heap without bound. Count
                    // drops without waking readers when nothing was queued.
                    {
                        let c = &mut t.table_mut(Proto::Udp)[nid];
                        let qbytes: usize = c.dataq.iter().map(|m| m.len()).sum();
                        if c.dataq.len() >= UDP_RX_META || qbytes + pkt.len() > UDP_BUF {
                            UDP_IN_ERRS.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                        c.dataq.push_back(pkt);
                    }
                    wakes.push(nid); // the spawned conv's readers wake
                }
            }
        }
    }
    for nid in wakes {
        conv::wake_conv(Proto::Udp, nid);
    }
}

/// udpadvise (udp.c:530-580): an ICMP error associated with the conv
/// qhangups it with the message — the err file carries it, and data
/// reads/writes fail while the hangup stands (sticky until close) —
/// unless ignoreadvice. The smoltcp ICMP error ingress (`Endpoint::Udp`)
/// does not invoke this helper.
#[allow(dead_code)] // exercised by the host pin today; the icmp-ingress caller is §12.7's recorded corner
pub(crate) fn udp_advise(id: usize, msg: &[u8]) {
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(Proto::Udp)[id];
        if c.ignoreadvice {
            return;
        }
        let m = msg.to_vec();
        c.errq.push_back(m.clone());
        c.hangup = Some(m);
    }
    // The wake after the table guard drops (netif's discipline): blocked
    // readers/writers re-check and take the hangup error.
    conv::wake_conv(Proto::Udp, id);
}

/// The udp stats file (udpstats, udp.c:585-596): the four tagged lines
/// (source tag names govern — the man's prose names the same four).
pub(crate) fn udp_stats() -> Vec<u8> {
    let mut out = Vec::new();
    let mut line = |key: &[u8], val: u64| {
        out.extend_from_slice(key);
        out.extend_from_slice(b": ");
        out.extend_from_slice(&dec(val));
        out.push(b'\n');
    };
    line(b"InDatagrams", UDP_IN.load(Ordering::Relaxed));
    line(b"NoPorts", UDP_NO_PORTS.load(Ordering::Relaxed));
    line(b"InErrors", UDP_IN_ERRS.load(Ordering::Relaxed));
    line(b"OutDatagrams", UDP_OUT.load(Ordering::Relaxed));
    out
}

// ---------------------------------------------------------------------------
// icmpv6 (contract §8 — the mapping corner, Pitfall P-E): `headers` mode
// (headers = 6, icmpctl6) + the FULL-PACKET data bridge.  Userspace
// builds/parses the IP6 header itself: on write the buffer starts at the
// IPv6 header (the donor's icmpkick6: padblock(bp, IP6HDR) — the kernel
// fills src/dst and, unless headers mode, the ident); on read the
// delivered block carries the packet WITH the IPv6 header (ping.c skips
// IPV6HDR_LEN = 40 both directions; ipconfig's recvrahost reads a
// Routeradv struct starting at the vcf field).  smoltcp's icmp socket is
// payload-level → the bridge SPLITS the user's packet on write (the bare
// ICMPv6 message to the socket, bound icmp::Endpoint::Ident(lport)) and
// SYNTHESIZES the IP6 header on read.
//
// THE HEADERS-MODE PREFIX (ICMP_USEAD6 = 40, the man's Icmp6hdr
// {unused[8], laddr[16], raddr[16]}): WRITE-SIDE ONLY — the donor's
// icmpkick6 consumes it (laddr/raddr at bytes 8..24/24..40) and the read
// side delivers the full packet from the IP6 header with NO prefix (the
// man documents the prefix "before a write"; ipconfig's recvrahost reads
// a Routeradv from byte 0 — source beats any both-directions reading).
// Note the overlay: the prefix's laddr/raddr sit at the SAME offsets as
// the IP6 header's src/dst — userspace (sendrs/sendra) writes the full
// packet and the prefix interpretation reads src/dst out of it.
//
// THE RECORDED CORNERS (the bridge's honest deltas):
// - smoltcp selects the source (RFC 6724). Unlike UDP, the ICMP socket
//   has no per-send source override: a headers-mode laddr of :: cannot
//   force an unspecified source for router solicitation.
// - The live Ethernet interface enables SLAAC. smoltcp handles neighbor
//   discovery and router advertisements internally; the ident-bound
//   ICMPv6 socket receives echo traffic, not RA/RS messages. The adapter
//   snoops neighbor traffic for `/net/arp`.
// - ttl on the synthesized read header carries the conv's CONFIGURED ttl
//   (smoltcp exposes no received hop limit — the v4 corner's twin; ping
//   prints it cosmetically).
// - The donor's ident overwrite (hnputs(p->icmpid, c->lport)) applies to
//   NON-headers writes only (icmpkick6's else arm); headers-mode writes
//   carry the user's message untouched.
// ---------------------------------------------------------------------------

/// The icmpv6 socket buffer sizing (the donor's icmpcreate6: a 64 KiB
/// Qmsg rq) rides the icmp module's ICMP_RX_META/ICMP_BUF — the merged
/// connect arm builds the identical shape.
///
/// The icmpv6 stats counters (icmpstats6's Nstats6 = 12 tagged lines +
/// the per-type in/out lines; bridge-maintained per P-M — smoltcp exposes
/// none).  The error counters are structurally still this era (smoltcp's
/// wire layer drops malformed frames below the socket, never surfaced).
static IN_MSGS6: AtomicU64 = AtomicU64::new(0);
static IN_ERRORS6: AtomicU64 = AtomicU64::new(0);
static OUT_MSGS6: AtomicU64 = AtomicU64::new(0);

/// The per-type counters (icmpnames6's Maxtype6 = 137).
static TYPE6_IN: [AtomicU64; 138] = [const { AtomicU64::new(0) }; 138];
static TYPE6_OUT: [AtomicU64; 138] = [const { AtomicU64::new(0) }; 138];

/// The per-type names (icmp6.c's icmpnames6[] — holes print NOTHING, the
/// donor's dead `else if(0)` arm governs; the v6 echo/ND/RA types carry
/// names).
const ICMP6_NAMES: [Option<&[u8]>; 138] = {
    let mut t: [Option<&[u8]>; 138] = [None; 138];
    t[0] = Some(b"EchoReply");
    t[1] = Some(b"UnreachableV6");
    t[2] = Some(b"PacketTooBigV6");
    t[3] = Some(b"TimeExceedV6");
    t[4] = Some(b"SrcQuench"); // (the donor's table shares slot 4 with InParmProblem's v4 name — its literal is SrcQuench)
    t[5] = Some(b"Redirect");
    t[8] = Some(b"EchoRequest");
    t[11] = Some(b"TimeExceed");
    t[12] = Some(b"InParmProblem");
    t[13] = Some(b"Timestamp");
    t[14] = Some(b"TimestampReply");
    t[15] = Some(b"InfoRequest");
    t[16] = Some(b"InfoReply");
    t[17] = Some(b"AddrMaskRequest");
    t[18] = Some(b"AddrMaskReply");
    t[128] = Some(b"EchoRequestV6");
    t[129] = Some(b"EchoReplyV6");
    t[133] = Some(b"RouterSolicit");
    t[134] = Some(b"RouterAdvert");
    t[135] = Some(b"NbrSolicit");
    t[136] = Some(b"NbrAdvert");
    t[137] = Some(b"RedirectV6");
    t
};

/// icmpv6's own ctl verb (icmpctl6, icmp6.c:281-292): `headers` sets
/// headers = 6 (the 40-byte ICMP_USEAD6 write-side prefix mode).
/// Anything else is the generic dispatch's unknown-verb error.
fn icmp6_ctl(id: usize, verb: &[u8], args: &[&[u8]]) -> Result<()> {
    match verb {
        b"headers" if args.is_empty() => {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            t.table_mut(Proto::Icmp6)[id].headers = 6;
            Ok(())
        }
        _ => Err("unknown control request"),
    }
}

// The icmpv6 socket creation rides the shared `Proto::Icmp | Proto::Icmp6`
// connect arm (the icmp socket is dual-family — dispatch keys on the
// destination's family).

/// The icmpv6 data write (icmpkick6, icmp6.c:236-279).  Returns the
/// buffer count on success (the donor returns n); a short/unroutable
/// write DROPS silently with a counter bump (the donor's freeblist arms
/// — pullupblock/IPICMPSZ).
pub(crate) fn icmp6_write_data(id: usize, buf: &[u8]) -> Result<u64> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let n = buf.len();
    let (sock, raddr, lport, headers6, sel) = {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        let c = &t.table(Proto::Icmp6)[id];
        (c.sock, c.raddr, c.lport, c.headers == 6, c.sel)
    };
    let Some(h) = sock else {
        // Never-connected conv: fire-and-forget (the donor's qwrite →
        // ipoput6 drops; the write succeeds).  Counted, never silent.
        IN_ERRORS6.fetch_add(1, Ordering::Relaxed);
        return Ok(n as u64);
    };
    // Split the buffer into (the endpoint, the bare ICMPv6 message).
    // The parse is bounds-only and never trusted for slicing —
    // the message boundary is the fixed 40 in both modes.  (No version
    // validation: the donor OVERWRITES vcf/src/dst/ident and recomputes
    // the checksum, so its consumers write zeroed header areas — ping.c
    // memsets, ipconfig's sendrs memsets.  Validating the version would
    // break the donor's own clients; the overwrite semantics govern.)
    let (dst16, msg_off): ([u8; 16], usize) = if headers6 {
        if n < 40 + 8 {
            // The donor's bound after consuming the ICMP_USEAD6 prefix:
            // blocklen < IPICMPSZ (the IP6HDR pad + the 8-byte icmp
            // header area) → freed; the write succeeds.
            IN_ERRORS6.fetch_add(1, Ordering::Relaxed);
            return Ok(n as u64);
        }
        // The prefix: {unused[8], laddr[16], raddr[16]} — the user's
        // raddr is the endpoint.  (laddr parsed, NOT wire-honored — the
        // module header's recorded corner.)
        let mut ra = [0u8; 16];
        ra.copy_from_slice(&buf[24..40]);
        (ra, 40)
    } else {
        if n < 40 + 8 {
            // blocklen(bp) < IPICMPSZ → freeblist (the write succeeds).
            // The +8 is the icmp header area the donor's ident overwrite
            // touches — the bridge's ident write has the same reach.
            IN_ERRORS6.fetch_add(1, Ordering::Relaxed);
            return Ok(n as u64);
        }
        // The full packet: the endpoint is the CONV's recorded raddr
        // (the donor's ipmove(p->dst, c->raddr) — the user's dst field
        // is overwritten).
        (raddr, 40)
    };
    // A v4-mapped endpoint on the v6 file — the udp module's v6-dst arm
    // mirrored (the honest error).
    if is_v4(&dst16) || dst16 == IP_NOADDR {
        return Err("bad ip address syntax");
    }
    let mut dst6 = [0u8; 16];
    dst6.copy_from_slice(&dst16);
    let mut msg = alloc::vec![0u8; n - msg_off];
    msg.copy_from_slice(&buf[msg_off..]);
    if !headers6 {
        // icmpkick6's non-headers arm: hnputs(p->icmpid, c->lport) — the
        // kernel OVERWRITES the message's ident field; the checksum is
        // zeroed (smoltcp recomputes at dispatch: parse ignores it, the
        // emit callback rewrites it).
        msg[4] = (lport >> 8) as u8;
        msg[5] = (lport & 0xff) as u8;
        msg[2] = 0;
        msg[3] = 0;
    }
    // The permanent-full arm (the icmp module's guard mirrored): a
    // message larger than the socket's TX payload buffer can NEVER
    // enqueue — error it now (the donor's Etoobig string) instead of
    // wedging the writer on a wake that can never come.
    if msg.len() > ICMP_BUF {
        return Err("read or write too large");
    }
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        let send_res = {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            let Some(core) = g.core_mut(sel) else { return Err("devip: no bound medium") };
            let s = core.sockets.get_mut::<icmp::Socket>(h);
            s.send_slice(&msg, IpAddress::Ipv6(smoltcp::wire::Ipv6Address::from(dst6)))
        };
        match send_res {
            Ok(()) => break,
            // A permanent failure smoltcp 0.14 collapses into the same
            // SendError surface as the transient full (an unspecified
            // destination).  Error out — blocking waits forever.
            Err(icmp::SendError::Unaddressable) => return Err("devip: unaddressable endpoint"),
            // TX buffer full (transient — the oversize arm is guarded
            // above): block until the drive frees space
            // (register → drop → block — the icmp module's shape).
            Err(icmp::SendError::BufferFull) => {
                if hooks.is_none() {
                    hooks = Some(stack::hooks()?);
                }
                let hks = hooks.unwrap();
                let pid = (hks.current)();
                {
                    let node = LockNode::new();
                    let mut t = conv::TABLES.lock(&node);
                    t.table_mut(Proto::Icmp6)[id].waiters.register(pid);
                }
                stack::register_net_waiter(pid);
                let mut sent = false;
                {
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    if let Some(core) = g.core_mut(sel) {
                        super::ICMP6_TX_SLOTS[id].arm(pid, stack::conv_key(Proto::Icmp6, id));
                        let s = core.sockets.get_mut::<icmp::Socket>(h);
                        s.register_send_waker(&crate::devip_waker::waker_for(
                            &super::ICMP6_TX_SLOTS[id],
                        ));
                        // The question is the send itself, under the waker's lock (THE BLOCK SHAPE).
                        sent = s
                            .send_slice(
                                &msg,
                                IpAddress::Ipv6(smoltcp::wire::Ipv6Address::from(dst6)),
                            )
                            .is_ok();
                    }
                }
                stack::drive_stack();
                if sent {
                    break;
                }
                (hks.block)();
            }
        }
    }
    OUT_MSGS6.fetch_add(1, Ordering::Relaxed);
    let ty = msg[0] as usize;
    if ty < 138 {
        TYPE6_OUT[ty].fetch_add(1, Ordering::Relaxed);
    }
    // Drive pending output before returning.
    stack::drive_stack();
    Ok(n as u64)
}

/// The icmpv6 data read (the donor's qread(c->rq) — Qmsg
/// datagram-at-once): the delivered block is the full-IPv6-packet shape
/// (the SYNTHESIZED 40-byte IP6 header + the message).  Blocks per the
/// seam's probe → drive → register/drop/block shape.
pub(crate) fn icmp6_read_data(id: usize, buf: &mut [u8]) -> Result<u64> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Icmp6)[id];
            if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    let s = core.sockets.get_mut::<icmp::Socket>(h);
                    if s.can_recv() {
                        let Ok((pkt, remote)) = s.recv() else {
                            drop(g);
                            continue;
                        };
                        let n = synthesize_v6_packet(pkt, &remote, c.laddr, c.ttl, buf);
                        IN_MSGS6.fetch_add(1, Ordering::Relaxed);
                        let ty = pkt.first().copied().unwrap_or(0) as usize;
                        if ty < 138 {
                            TYPE6_IN[ty].fetch_add(1, Ordering::Relaxed);
                        }
                        return Ok(n as u64);
                    }
                }
            }
        }
        // Flush pending work before blocking.
        stack::drive_stack();
        let mut ready = false;
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Icmp6)[id];
            let has_data = if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                match g.core_ref(sel) {
                    Some(core) => core.sockets.get::<icmp::Socket>(h).can_recv(),
                    None => false,
                }
            } else {
                false
            };
            if has_data {
                continue;
            }
            if hooks.is_none() {
                hooks = Some(stack::hooks()?);
            }
            if (hooks.as_ref().unwrap().note_pending)() {
                return Err("interrupted");
            }
            let hks = hooks.unwrap();
            let pid = (hks.current)();
            c.waiters.register(pid);
            stack::register_net_waiter(pid);
            if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    super::ICMP6_RX_SLOTS[id].arm(pid, stack::conv_key(Proto::Icmp6, id));
                    let s = core.sockets.get_mut::<icmp::Socket>(h);
                    s.register_recv_waker(&crate::devip_waker::waker_for(
                        &super::ICMP6_RX_SLOTS[id],
                    ));
                    // The question, under the waker's own lock (THE BLOCK SHAPE).
                    ready = s.can_recv();
                }
            }
        }
        if !ready {
            (hooks.unwrap().block)();
        }
    }
}

/// Synthesize the 40-byte IP6 header around the received ICMPv6 message
/// (devip's full-packet read semantics — goticmpkt6 qpasses the whole
/// block WITH the wire packet's header).  Fields: vcf 0x60, ploadlen =
/// the message length, nexthdr 58 (ICMPv6), ttl = the conv's CONFIGURED
/// ttl (smoltcp exposes no received hop limit — the recorded corner),
/// src = the sender (the socket's recv metadata), dst = the conv's
/// recorded local (or the resolved local when unspecified).  Qmsg
/// truncation: a short buffer discards the excess.
fn synthesize_v6_packet(pkt: &[u8], remote: &IpAddress, laddr: [u8; 16], ttl: u32, buf: &mut [u8]) -> usize {
    let total = 40 + pkt.len();
    let n = total.min(buf.len());
    if n == 0 {
        return 0;
    }
    let mut hdr = [0u8; 40];
    hdr[0] = 0x60; // version 6, tc/flow 0
    let pl = (pkt.len() as u16).to_be_bytes();
    hdr[4] = pl[0];
    hdr[5] = pl[1];
    hdr[6] = 58; // next header: ICMPv6
    hdr[7] = ttl.min(255) as u8;
    let remote16 = match remote {
        IpAddress::Ipv6(r) => r.octets(),
        IpAddress::Ipv4(r) => v4prefix_of(&r.octets()),
        #[allow(unreachable_patterns)]
        _ => IP_NOADDR,
    };
    hdr[8..24].copy_from_slice(&remote16);
    let local = if laddr == IP_NOADDR { super::ipifc::find_local_ip(&remote16) } else { laddr };
    hdr[24..40].copy_from_slice(&local);
    let hcpy = n.min(40);
    buf[..hcpy].copy_from_slice(&hdr[..hcpy]);
    if n > 40 {
        let rest = n - 40;
        buf[40..n].copy_from_slice(&pkt[..rest]);
    }
    n
}

/// The icmpv6 stats file (icmpstats6, icmp6.c:835-860): the 12 tagged
/// lines (the bridge-observable ones move; the error counters are
/// structurally still — recorded per P-M), then the per-type in/out
/// lines for the NAMED types (the donor's dead `else if(0)` arm: holes
/// print nothing).
pub(crate) fn icmp6_stats() -> Vec<u8> {
    let mut out = Vec::new();
    let mut line = |key: &[u8], val: u64| {
        out.extend_from_slice(key);
        out.extend_from_slice(b": ");
        out.extend_from_slice(&dec(val));
        out.push(b'\n');
    };
    // Nstats6's order (icmp6.c:31-44 + statnames6).
    line(b"InMsgs", IN_MSGS6.load(Ordering::Relaxed));
    line(b"InErrors", IN_ERRORS6.load(Ordering::Relaxed));
    line(b"OutMsgs", OUT_MSGS6.load(Ordering::Relaxed));
    line(b"CsumErrs", 0);
    line(b"LenErrs", 0);
    line(b"HlenErrs", 0);
    line(b"HoplimErrs", 0);
    line(b"IcmpCodeErrs", 0);
    line(b"TargetErrs", 0);
    line(b"OptlenErrs", 0);
    line(b"AddrmxpErrs", 0);
    line(b"RouterAddrErrs", 0);
    for (i, name) in ICMP6_NAMES.iter().enumerate() {
        if let Some(n) = name {
            out.extend_from_slice(n);
            out.extend_from_slice(b": ");
            out.extend_from_slice(&dec(TYPE6_IN[i].load(Ordering::Relaxed)));
            out.push(b' ');
            out.extend_from_slice(&dec(TYPE6_OUT[i].load(Ordering::Relaxed)));
            out.push(b'\n');
        }
    }
    out
}

// ---------------------------------------------------------------------------
// TCP: smoltcp owns the state machine. The devip bridge handles the
// accept pool, blocking connect, close and hangup, control, status and GC.
//
// THE STATS HONESTY RULE (P-M): the bridge increments a counter at every
// packet transition it OBSERVES (connect initiation → ActiveOpens; accept
// pop → PassiveOpens; send/recv completions → OutSegs/InSegs; abort() →
// OutRsts).  smoltcp exposes NO packet counters and no retransmit/reseq/
// recovery internals, so those tags print 0.
// ---------------------------------------------------------------------------

/// The 28 stats tags (tcp.c:348-375's statnames[] — the SOURCE's list;
/// the man documents only 11, [man-vs-src] recorded in contract §5.3).
pub(crate) const TCPSTAT_ACTIVE_OPENS: usize = 2;
pub(crate) const TCPSTAT_PASSIVE_OPENS: usize = 3;
#[allow(dead_code)] // EstabResets is zero-mapped this era (see TCP_STATS)
pub(crate) const TCPSTAT_ESTAB_RESETS: usize = 4;
pub(crate) const TCPSTAT_CURR_ESTAB: usize = 5;
pub(crate) const TCPSTAT_IN_SEGS: usize = 6;
pub(crate) const TCPSTAT_OUT_SEGS: usize = 7;
#[allow(dead_code)] // the retransmit/reseq/recovery block: smoltcp-internal, zero-mapped
pub(crate) const TCPSTAT_RETRANS_SEGS: usize = 8;
pub(crate) const TCPSTAT_IN_ERRS: usize = 11;
pub(crate) const TCPSTAT_OUT_RSTS: usize = 12;

const TCP_STAT_NAMES: [&[u8]; 28] = [
    b"MaxConn",
    b"MaxSegment",
    b"ActiveOpens",
    b"PassiveOpens",
    b"EstabResets",
    b"CurrEstab",
    b"InSegs",
    b"OutSegs",
    b"RetransSegs",
    b"RetransSegsSent",
    b"RetransTimeouts",
    b"InErrs",
    b"OutRsts",
    b"CsumErrs",
    b"HlenErrs",
    b"LenErrs",
    b"OutOfOrder",
    b"Resequenced",
    b"ReseqBytelim",
    b"ReseqPktlim",
    b"Delayack",
    b"Wopenack",
    b"Recovery",
    b"RecoveryDone",
    b"RecoveryRTO",
    b"RecoveryNoSeq",
    b"RecoveryCwind",
    b"RecoveryPA",
];

/// The bridge-maintained counters (pub(crate) for the P-M pin's
/// delta assertions).
pub(crate) static TCP_STATS: [AtomicU64; 28] = [const { AtomicU64::new(0) }; 28];

/// The CurrEstab decrement (conv_close's tcp arm — the conv left
/// Established).
pub(crate) fn tcp_curr_estab_dec() {
    let _ = TCP_STATS[TCPSTAT_CURR_ESTAB]
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_sub(1));
}

/// The accept-pop bookkeeping (devip.rs's listen path): the incoming call
/// materialized → PassiveOpens; an already-Established member counts into
/// CurrEstab and marks the new conv (its close unwinds).
pub(crate) fn tcp_note_passive_open(t: &mut conv::ConvTables, nid: usize, established: bool) {
    TCP_STATS[TCPSTAT_PASSIVE_OPENS].fetch_add(1, Ordering::Relaxed);
    if established {
        t.table_mut(Proto::Tcp)[nid].estab = true;
        TCP_STATS[TCPSTAT_CURR_ESTAB].fetch_add(1, Ordering::Relaxed);
    }
}

/// `tcpporthogdefense` records a global toggle. smoltcp has no corresponding behavior.
static TCP_PORT_HOG_DEFENSE: AtomicU64 = AtomicU64::new(0);

/// The bridge's connect deadline (P-K's Etimedout arm): the donor's SYN
/// retransmit schedule gives up at MAXBACKOFF ≈ 2–3 min; smoltcp
/// retransmits FOREVER (no give-up), so the Etimedout mapping needs a
/// bridge-side deadline.  120 s sits in the donor's envelope, past
/// smoltcp's 60 s RTO max (at least one max-interval retransmit precedes
/// the give-up), and is never exercised by the happy-path gates.  The
/// host pin fast-forwards the stub clock past it.
const TCP_CONNECT_TIMEOUT_MS: i64 = 120_000;

/// The 11-state rename table (contract §5.2): smoltcp `tcp::State` → the
/// devip `tcpstates[]` strings — a pure 1:1 rename, pinned arm-by-arm.
pub(crate) fn tcp_state_name(s: tcp::State) -> &'static [u8] {
    match s {
        tcp::State::Closed => b"Closed",
        tcp::State::Listen => b"Listen",
        tcp::State::SynSent => b"Syn_sent",
        tcp::State::SynReceived => b"Syn_received",
        tcp::State::Established => b"Established",
        tcp::State::FinWait1 => b"Finwait1",
        tcp::State::FinWait2 => b"Finwait2",
        tcp::State::CloseWait => b"Close_wait",
        tcp::State::Closing => b"Closing",
        tcp::State::LastAck => b"Last_ack",
        tcp::State::TimeWait => b"Time_wait",
    }
}

/// Create a tcp socket (2048/2048 buffers per contract §12.3, hop limit
/// = conv.ttl — §12.8's no-leak rule).
///
/// Disable Nagle and delayed ACKs on both connecting and listening
/// sockets (`AcceptPool::spawn_listener`). The two writes in SConn's
/// count-then-payload exchange must progress without waiting for a timer
/// drive. Prompt ACKs also let bulk writes drain a full send buffer.
fn tcp_socket(ttl: u32) -> tcp::Socket<'static> {
    let mut s = tcp::Socket::new(
        tcp::SocketBuffer::new(alloc::vec![0; stack::POOL_SOCK_BUF]),
        tcp::SocketBuffer::new(alloc::vec![0; stack::POOL_SOCK_BUF]),
    );
    if ttl > 0 && ttl <= 255 {
        s.set_hop_limit(Some(ttl as u8));
    }
    s.set_nagle_enabled(false);
    s.set_ack_delay(None);
    s
}


/// The handshake is over: the connection WAS established, whatever it has
/// done since.  The connect's wait ends on every one of these states — a
/// peer that writes and closes before the connect looks again leaves the
/// socket in CloseWait. `Closed` and `Listen` have no connection;
/// `SynSent` and `SynReceived` are still handshaking.
pub(crate) fn tcp_handshake_over(state: tcp::State) -> bool {
    !matches!(
        state,
        tcp::State::Closed | tcp::State::Listen | tcp::State::SynSent | tcp::State::SynReceived
    )
}

/// The P-K blocking connect wait (the donor's connectctlmsg sleep on
/// c->cr until Connected/failed): probe the socket state → the handshake
/// over (Established, and every state past it — see
/// [`tcp_handshake_over`]) maps Connected; Closed mid-handshake maps
/// Econrefused (the donor's
/// localclose(s, Econrefused) on RST-to-SYN); the bridge deadline maps
/// Etimedout (the donor's retransmit-exhaustion arm — smoltcp retransmits
/// forever, so the deadline is ours).  The wait is the seam's
/// wakeup-loss-free shape — probe → DRIVE → RE-PROBE → register/arm →
/// block: on loopback the drive completes the handshake SYNCHRONOUSLY
/// (the SYN loops in, the SYN-ACK loops back — the Established
/// transition and its waker fire DURING the drive), so the re-probe
/// after the drive is load-bearing (a wake fired mid-drive readies a
/// RUNNING proc — a no-op; without the re-probe the block wedges).
fn tcp_connect_wait(id: usize) -> Result<()> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let deadline = stack::instant_now() + Duration::from_millis(TCP_CONNECT_TIMEOUT_MS as u64);
    let mut hooks: Option<stack::DevipHooks> = None;
    enum Probe {
        Established,
        Closed,
        Progress,
    }
    // One probe of the socket state (TABLES → STACK nesting).
    let probe_state = |id: usize| {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        match t.table(Proto::Tcp)[id].sock {
            Some(h) => {
                let sel = t.table(Proto::Tcp)[id].sel;
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                match g.core_ref(sel) {
                    Some(core) => {
                        let s = core.sockets.get::<tcp::Socket>(h);
                        match s.state() {
                            tcp::State::Closed => Probe::Closed,
                            _ if tcp_handshake_over(s.state()) => Probe::Established,
                            _ => Probe::Progress,
                        }
                    }
                    None => Probe::Closed,
                }
            }
            None => Probe::Closed,
        }
    };
    loop {
        match probe_state(id) {
            Probe::Established => {
                let node = LockNode::new();
                let mut t = conv::TABLES.lock(&node);
                t.table_mut(Proto::Tcp)[id].estab = true;
                TCP_STATS[TCPSTAT_CURR_ESTAB].fetch_add(1, Ordering::Relaxed);
                super::netlog::netlog_dbg!(super::netlog::LOG_TCP, "devip: tcp {id} connect established");
                return Ok(());
            }
            Probe::Closed => {
                super::netlog::netlog_dbg!(super::netlog::LOG_TCP, "devip: tcp {id} connect refused");
                return Err(tcp_connect_fail(id, "connection refused"));
            }
            Probe::Progress => {}
        }
        if stack::instant_now() >= deadline {
            super::netlog::netlog_dbg!(super::netlog::LOG_TCP, "devip: tcp {id} connect timed out");
            return Err(tcp_connect_fail(id, "connection timed out"));
        }
        // Drive (the SYN leaves / the loopback handshake completes here),
        // then RE-PROBE before registering — a wake fired mid-drive is
        // consumed by the re-probe, never by a later block.
        stack::drive_stack();
        match probe_state(id) {
            Probe::Established => continue, // the top arm records + returns
            Probe::Closed => continue,      // the top arm maps Econrefused
            Probe::Progress => {}
        }
        if stack::instant_now() >= deadline {
            return Err(tcp_connect_fail(id, "connection timed out"));
        }
        // Clear the wake flag before registration. A racing wake publishes
        // `wake_pending` and Ready under PROC_TABLE; `block()` checks under
        // the same lock before parking.
        if hooks.is_none() {
            hooks = Some(stack::hooks()?);
        }
        let hks = hooks.unwrap();
        let pid = (hks.current)();
        let mut ready = false;
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Tcp)[id];
            c.waiters.register(pid);
            if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    super::TCP_RX_SLOTS[id].arm(pid, stack::conv_key(Proto::Tcp, id));
                    let s = core.sockets.get_mut::<tcp::Socket>(h);
                    s.register_recv_waker(&crate::devip_waker::waker_for(&super::TCP_RX_SLOTS[id]));
                    // The handshake over, or refused (THE BLOCK SHAPE).
                    ready = tcp_handshake_over(s.state()) || s.state() == tcp::State::Closed;
                }
            }
        }
        stack::register_net_waiter(pid);
        if !ready {
            (hks.block)();
        }
    }
}

/// The connect failure tail (the donor's localclose + Fsconnected(c,
/// reason)): the socket is dropped, the conv goes Connected at the FILE
/// level with the reason hung on it (reads/writes error Ehungup; the err
/// file carries the reason — contract §3), and any co-blocked readers
/// wake.  The ctl write then errors with the reason.
fn tcp_connect_fail(id: usize, reason: &'static str) -> &'static str {
    let sock = {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(Proto::Tcp)[id];
        c.state = ConvState::Connected;
        c.hangup = Some(reason.as_bytes().to_vec());
        c.errq.push_back(reason.as_bytes().to_vec());
        c.sock.take()
    };
    if let Some(h) = sock {
        // No RST needed (the refused case: the peer already sent it; the
        // timeout case: nobody is there) — just remove the half-open
        // socket from the set (its own core's set — the two-core seam).
        let sel = {
            let node = LockNode::new();
            let t = conv::TABLES.lock(&node);
            t.table(Proto::Tcp)[id].sel
        };
        let node = LockNode::new();
        let mut g = stack::STACK.lock(&node);
        if let Some(core) = g.core_mut(sel) {
            core.sockets.remove(h);
        }
    }
    conv::wake_conv(Proto::Tcp, id);
    reason
}

/// tcp's own ctl verbs (tcpctl, tcp.c:3330-3345).
fn tcp_ctl(id: usize, verb: &[u8], args: &[&[u8]]) -> Result<()> {
    match verb {
        b"close" if args.is_empty() => tcp_close_verb(id, CloseKind::Graceful),
        b"hangup" if args.is_empty() => tcp_close_verb(id, CloseKind::Abort),
        b"hangupxmit" if args.is_empty() => tcp_close_verb(id, CloseKind::XmitDrain),
        b"keepalive" => {
            // tcpstartka (tcp.c:2924-2941): requires Established — the
            // donor's typo is the string VERBATIM; the default is 30000 ms
            // (contract §5.1).  Values below MSPTICK (50 ms) leave the
            // donor's timer unset — the record still applies (the conv
            // carries the value; the era's smoltcp mapping sets it).
            let ms = match args.first() {
                None => 30_000,
                Some(a) => atoi(a),
            };
            let sock = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                t.table(Proto::Tcp)[id].sock
            };
            let Some(h) = sock else {
                return Err("connection must be in Establised state");
            };
            let sel = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                t.table(Proto::Tcp)[id].sel
            };
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            let Some(core) = g.core_mut(sel) else {
                return Err("devip: no bound medium");
            };
            let s = core.sockets.get_mut::<tcp::Socket>(h);
            if s.state() != tcp::State::Established {
                return Err("connection must be in Establised state");
            }
            s.set_keep_alive(Some(Duration::from_millis(u64::from(ms))));
            Ok(())
        }
        b"checksum" => {
            // Record and log the request; smoltcp always computes checksums.
            // A bare `checksum` defaults to enabled.
            let n = args.first().map(|a| atoi(a)).unwrap_or(1);
            {
                let node = LockNode::new();
                let mut t = conv::TABLES.lock(&node);
                t.table_mut(Proto::Tcp)[id].nochecksum = n == 0;
            }
            super::netlog::emit(
                super::netlog::LOG_TCP,
                alloc::format!("tcp: checksum {n} accepted-and-recorded (no smoltcp mechanism)").into_bytes(),
            );
            Ok(())
        }
        b"tcpporthogdefense" => {
            // tcpporthogdefensectl: a GLOBAL toggle, `on`|`off` only.
            // Record and log the request without changing smoltcp.
            let Some(v) = args.first() else {
                return Err("unknown value for tcpporthogdefense");
            };
            let on = match *v {
                b"on" => 1u64,
                b"off" => 0u64,
                _ => return Err("unknown value for tcpporthogdefense"),
            };
            TCP_PORT_HOG_DEFENSE.store(on, Ordering::Relaxed);
            super::netlog::emit(
                super::netlog::LOG_TCP,
                alloc::format!("tcp: tcpporthogdefense {} accepted-and-recorded (no smoltcp mechanism)", if on == 1 { "on" } else { "off" })
                    .into_bytes(),
            );
            Ok(())
        }
        _ => Err("unknown control request"),
    }
}

/// The close-kind (P-L; tcp.c's tcpclose2/tcphangup/tcpxmitclose).
enum CloseKind {
    /// `close` → `socket.close()` (FIN).  smoltcp's egress emits the FIN
    /// only once the segment covers the TX buffer's tail — the FIN is
    /// sequenced AFTER queued data by construction.
    Graceful,
    /// `hangup` → `socket.abort()` (RST — "one reset packet will be
    /// sent", smoltcp socket/tcp.rs).
    Abort,
    /// `hangupxmit` (source-only verb) → close-after-TX-drain.  On the
    /// wire this IS close() (the FIN never precedes queued data); the
    /// donor's close-vs-hangupxmit distinction is the rq flush, which
    /// smoltcp has no mechanism for — a recorded mapping corner.
    XmitDrain,
}

/// The close/hangup/hangupxmit verbs.  On an ANNOUNCED conv (the
/// listener): the donor's tcpclose/tcpxmitclose Listen arms run
/// `Fsconnected(c, "Hangup")` — the parked listen open wakes and errors
/// "listen hungup"; the pool tears down (unpopped members are aborted —
/// a recorded corner: the donor FINs its incall convs, but r9's unpopped
/// members have no conv to carry a graceful close).  On a connected conv:
/// the socket close/abort per the kind.
fn tcp_close_verb(id: usize, kind: CloseKind) -> Result<()> {
    let (is_listener, sock, pools) = {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(Proto::Tcp)[id];
        let is_listener = !c.pools.is_empty()
            || matches!(c.state, ConvState::Announced | ConvState::Announcing);
        if is_listener {
            c.hangup = Some(b"Hangup".to_vec());
            c.errq.push_back(b"Hangup".to_vec());
        }
        // The listener's own socket (it has none — defensive take) and the
        // pools leave the conv; a CONNECTED conv KEEPS its socket handle —
        // the donor's close/hangup doesn't free the conv (the status file
        // still reads the closing state machine; conv_close owns the drop).
        (
            is_listener,
            if is_listener { c.sock.take() } else { c.sock },
            core::mem::take(&mut c.pools),
        )
    };
    if is_listener {
        for pool in pools {
            pool.teardown();
        }
        if let Some(h) = sock {
            // An announced conv carries no socket of its own; defensive.
            let sel = {
                let node = LockNode::new();
                let t = conv::TABLES.lock(&node);
                t.table(Proto::Tcp)[id].sel
            };
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                core.sockets.remove(h);
            }
        }
        // The parked listener's wake (after the table guard dropped).
        conv::wake_conv(Proto::Tcp, id);
        return Ok(());
    }
    let Some(h) = sock else {
        // An Idle conv: the donor's localclose on a Closed tcb — a
        // no-op at the file level.  Accept.
        return Ok(());
    };
    {
        let sel = {
            let node = LockNode::new();
            let t = conv::TABLES.lock(&node);
            t.table(Proto::Tcp)[id].sel
        };
        let node = LockNode::new();
        let mut g = stack::STACK.lock(&node);
        if let Some(core) = g.core_mut(sel) {
            let s = core.sockets.get_mut::<tcp::Socket>(h);
            match kind {
                CloseKind::Graceful | CloseKind::XmitDrain => s.close(),
                CloseKind::Abort => {
                    s.abort();
                    TCP_STATS[TCPSTAT_OUT_RSTS].fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
    // CurrEstab unwinds (the conv left/was leaving Established).
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let c = &mut t.table_mut(Proto::Tcp)[id];
        if c.estab {
            c.estab = false;
            tcp_curr_estab_dec();
        }
    }
    // The FIN/RST leaves now (the generic ctl tail also drives).
    stack::drive_stack();
    Ok(())
}

/// The tcp data read (the donor's `qread(c->rq)` — a BYTE STREAM):
/// recv from the conv's socket; EOF(0) when the peer closed and the
/// buffer drained (RecvError::Finished — the donor's qread-returns-0
/// arm); Ehungup when the conv's queues are hung (the connect-failure /
/// hangup markers — qhangup's shape); otherwise the seam's probe →
/// drive → re-probe → register/arm → block.
pub(crate) fn tcp_read_data(id: usize, buf: &mut [u8]) -> Result<u64> {
    tcp_read_data_deadline(id, buf, 0)
}

/// The timed twin of [`tcp_read_data`]: `timeout_ms == 0` blocks, otherwise
/// the read returns `connection timed out` once the deadline passes.
pub(crate) fn tcp_read_data_deadline(id: usize, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
    tcp_readv_deadline(id, &mut [buf], timeout_ms)
}

pub(crate) fn tcp_readv_deadline(id: usize, bufs: &mut [&mut [u8]], timeout_ms: u64) -> Result<u64> {
    let deadline = if timeout_ms == 0 {
        None
    } else {
        Some(stack::now_ticks().saturating_add(timeout_ms))
    };
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        if let Some(deadline) = deadline
            && stack::now_ticks() >= deadline
        {
            return Err("connection timed out");
        }
        enum R {
            Done(u64),
            Eof,
            Block,
        }
        let r = {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Tcp)[id];
            if c.hangup.is_some() {
                return Err("i/o on hungup channel");
            }
            match c.sock {
                Some(h) => {
                    let sel = c.sel;
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    let Some(core) = g.core_mut(sel) else {
                        return Err("devip: no bound medium");
                    };
                    let s = core.sockets.get_mut::<tcp::Socket>(h);
                    if s.can_recv() {
                        let mut total = 0;
                        for dst in bufs.iter_mut() {
                            let Ok(n) = s.recv_slice(dst) else { break };
                            total += n;
                            if n < dst.len() || !s.can_recv() {
                                break;
                            }
                        }
                        TCP_STATS[TCPSTAT_IN_SEGS].fetch_add(1, Ordering::Relaxed);
                        R::Done(total as u64)
                    } else if !s.may_recv()
                        && !matches!(
                            s.state(),
                            tcp::State::Listen
                                | tcp::State::SynSent
                                | tcp::State::SynReceived
                        )
                    {
                        // Peer closed and the buffer is drained (or the
                        // socket aborted) → the donor's EOF read.  A
                        // socket still MID-HANDSHAKE is not EOF: the
                        // accepted connection's first read waits for
                        // Established.
                        R::Eof
                    } else {
                        R::Block
                    }
                }
                None => {
                    // Socket-less: an Idle conv EOFs (closeconv's
                    // qclosed arm — a gc-stolen conv's reader EOFs); an
                    // announced conv's data read BLOCKS (the listener
                    // never receives — the donor's qread on its rq).
                    if c.state == ConvState::Idle {
                        R::Eof
                    } else {
                        R::Block
                    }
                }
            }
        };
        match r {
            R::Done(n) => return Ok(n),
            R::Eof => return Ok(0),
            R::Block => {}
        }
        // Flush pending loopback work, then re-probe before blocking.
        stack::drive_stack();
        let mut ready = false;
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let c = &mut t.table_mut(Proto::Tcp)[id];
            if c.hangup.is_some() {
                continue; // the top probe takes the error
            }
            let can = if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                match g.core_ref(sel) {
                    Some(core) => {
                        let s = core.sockets.get::<tcp::Socket>(h);
                        s.can_recv()
                            || (!s.may_recv()
                                && !matches!(
                                    s.state(),
                                    tcp::State::Listen
                                        | tcp::State::SynSent
                                        | tcp::State::SynReceived
                                ))
                    }
                    None => true,
                }
            } else {
                c.state == ConvState::Idle
            };
            if can {
                continue; // the top probe delivers/EOFs
            }
            // Register, drop, block (devpipe's wakeup-loss-free shape).
            if hooks.is_none() {
                hooks = Some(stack::hooks()?);
            }
            // The donor's notepending pre-check (qread's sleep): a
            // queued note interrupts the read — post_note READIED us
            // (proc.rs push_note), so reaching the block arm again
            // with a pending note means nothing else will.
            if (hooks.as_ref().unwrap().note_pending)() {
                return Err("interrupted");
            }
            let hks = hooks.unwrap();
            let pid = (hks.current)();
            c.waiters.register(pid);
            stack::register_net_waiter(pid);
            if let Some(h) = c.sock {
                let sel = c.sel;
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    super::TCP_RX_SLOTS[id].arm(pid, stack::conv_key(Proto::Tcp, id));
                    let s = core.sockets.get_mut::<tcp::Socket>(h);
                    s.register_recv_waker(&crate::devip_waker::waker_for(&super::TCP_RX_SLOTS[id]));
                    // Data, or the end of file — the loop's two (THE BLOCK SHAPE).
                    ready = s.can_recv()
                        || (!s.may_recv()
                            && !matches!(
                                s.state(),
                                tcp::State::Listen
                                    | tcp::State::SynSent
                                    | tcp::State::SynReceived
                            ));
                }
            }
        }
        if !ready {
            let hks = hooks.unwrap();
            if let Some(deadline) = deadline {
                let now = stack::now_ticks();
                if now >= deadline {
                    return Err("connection timed out");
                }
                (hks.block_timeout)(deadline - now);
            } else {
                (hks.block)();
            }
        }
    }
}

/// The tcp data write (the donor's qwrite(c->wq)): queue the bytes into
/// the socket's TX buffer, looping while a full buffer blocks (register
/// the SEND waker, drive, block — the icmp write's shape).  Writes on a
/// hung conv error Ehungup; writes on a socket whose send half closed
/// (our close/peer's full close) error Ehungup (the donor's
/// qwrite-on-closed-queue arm).
pub(crate) fn tcp_write_data(id: usize, buf: &[u8]) -> Result<u64> {
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let n = buf.len();
    let mut hooks: Option<stack::DevipHooks> = None;
    let mut sent = 0usize;
    while sent < n {
        enum W {
            Sent(usize),
            Block,
        }
        let w = {
            let node = LockNode::new();
            let t = conv::TABLES.lock(&node);
            let c = &t.table(Proto::Tcp)[id];
            if c.hangup.is_some() {
                return Err("i/o on hungup channel");
            }
            match c.sock {
                Some(h) => {
                    let sel = c.sel;
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    let Some(core) = g.core_mut(sel) else {
                        return Err("devip: no bound medium");
                    };
                    let s = core.sockets.get_mut::<tcp::Socket>(h);
                    if !s.may_send() {
                        // Closed send half — the donor's qwrite on a hung
                        // wq.
                        return Err("i/o on hungup channel");
                    }
                    if !s.can_send() {
                        W::Block
                    } else {
                        match s.send_slice(&buf[sent..]) {
                            Ok(0) => W::Block, // a zero enqueue: full — block
                            Ok(m) => {
                                TCP_STATS[TCPSTAT_OUT_SEGS].fetch_add(1, Ordering::Relaxed);
                                W::Sent(m)
                            }
                            Err(_) => return Err("i/o on hungup channel"),
                        }
                    }
                }
                None => {
                    // A never-connected conv: the donor's qwrite queues
                    // the block and the state machine never drains it —
                    // the write SUCCEEDS (fire-and-forget, the icmp/udp
                    // never-connected shape).  Counted, never silent.
                    TCP_STATS[TCPSTAT_IN_ERRS].fetch_add(1, Ordering::Relaxed);
                    return Ok(n as u64);
                }
            }
        };
        match w {
            W::Sent(m) => sent += m,
            W::Block => {
                // Buffer full.  Drive FIRST (a peer ACK already queued
                // frees space now), then re-probe before parking — a
                // send waker fired mid-drive readies a RUNNING proc (a
                // no-op), so the register+block below must come after a
                // post-drive re-probe (the connect wait's shape).
                stack::drive_stack();
                let sendable = {
                    let node = LockNode::new();
                    let t = conv::TABLES.lock(&node);
                    let c = &t.table(Proto::Tcp)[id];
                    if c.hangup.is_some() {
                        return Err("i/o on hungup channel");
                    }
                    match c.sock {
                        Some(h) => {
                            let sel = c.sel;
                            let node = LockNode::new();
                            let g = stack::STACK.lock(&node);
                            match g.core_ref(sel) {
                                Some(core) => {
                                    let s = core.sockets.get::<tcp::Socket>(h);
                                    s.may_send() && s.can_send()
                                }
                                None => false,
                            }
                        }
                        None => false,
                    }
                };
                if sendable {
                    continue;
                }
                if hooks.is_none() {
                    hooks = Some(stack::hooks()?);
                }
                let hks = hooks.unwrap();
                let pid = (hks.current)();
                let mut ready = false;
                {
                    let node = LockNode::new();
                    let mut t = conv::TABLES.lock(&node);
                    let c = &mut t.table_mut(Proto::Tcp)[id];
                    c.waiters.register(pid);
                    if let Some(h) = c.sock {
                        let sel = c.sel;
                        let node = LockNode::new();
                        let mut g = stack::STACK.lock(&node);
                        if let Some(core) = g.core_mut(sel) {
                            super::TCP_TX_SLOTS[id].arm(pid, stack::conv_key(Proto::Tcp, id));
                            let s = core.sockets.get_mut::<tcp::Socket>(h);
                            s.register_send_waker(&crate::devip_waker::waker_for(
                                &super::TCP_TX_SLOTS[id],
                            ));
                            // The question, under the waker's own lock (THE BLOCK SHAPE).
                            ready = s.may_send() && s.can_send();
                        }
                    }
                }
                stack::register_net_waiter(pid);
                if !ready {
                    (hks.block)();
                }
            }
        }
    }
    // Drive synchronous loopback before returning.
    stack::drive_stack();
    Ok(n as u64)
}

/// The tcp status line (tcpstate, tcp.c:493-509 — contract §5.2):
/// `"State qin %d qout %d rq %d.%d srtt %d mdev %d sst %lud cwin %lud
/// swin %lud>>%d rwin %lud>>%d qscale %d timer.start %d timer.count %d
/// rerecv %d katimer.start %d katimer.count %d\n"`.  Real where smoltcp
/// exposes it (state via the rename table, qin/qout = the socket's
/// recv/send queue bytes), fixed/zero elsewhere (smoltcp 0.14 exposes
/// none of the timer/reseq/window-scale internals — the contract's
/// zero-mapped tail; gates assert the FORMAT and the state/qin/qout
/// fields, never the zeros).
pub(crate) fn tcp_status(id: usize) -> Vec<u8> {
    let (name, qin, qout) = {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        let c = &t.table(Proto::Tcp)[id];
        match c.sock {
            Some(h) => {
                let sel = c.sel;
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                match g.core_ref(sel) {
                    Some(core) => {
                        let s = core.sockets.get::<tcp::Socket>(h);
                        (tcp_state_name(s.state()), s.recv_queue() as u64, s.send_queue() as u64)
                    }
                    None => (b"Closed".as_ref(), 0, 0),
                }
            }
            // The ANNOUNCED conv (the pool owner) IS the listener; an
            // Idle conv reads Closed (the donor's tcpcreate state).
            None => {
                if !c.pools.is_empty() {
                    (b"Listen".as_ref(), 0, 0)
                } else {
                    (b"Closed".as_ref(), 0, 0)
                }
            }
        }
    };
    let mut out = Vec::new();
    out.extend_from_slice(name);
    out.extend_from_slice(b" qin ");
    out.extend_from_slice(&dec(qin));
    out.extend_from_slice(b" qout ");
    out.extend_from_slice(&dec(qout));
    out.extend_from_slice(
        b" rq 0.0 srtt 0 mdev 0 sst 0 cwin 0 swin 0>>0 rwin 0>>0 qscale 0 timer.start 0 timer.count 0 rerecv 0 katimer.start 0 katimer.count 0\n",
    );
    out
}

/// The tcp stats file (tcpstats, tcp.c:3348-3360): the 28 tagged lines
/// from the bridge-maintained counters (P-M).
pub(crate) fn tcp_stats() -> Vec<u8> {
    let mut out = Vec::new();
    for (i, name) in TCP_STAT_NAMES.iter().enumerate() {
        out.extend_from_slice(name);
        out.extend_from_slice(b": ");
        out.extend_from_slice(&dec(TCP_STATS[i].load(Ordering::Relaxed)));
        out.push(b'\n');
    }
    out
}

/// The tcp gc (contract §5.4 — the donor's tcpgc reaps stale convs under
/// clone pressure; the smoltcp-era mapping of "the tcb is done": the
/// conv's socket is FULLY CLOSED).  The donor's action is localclose(c,
/// Etimedout) — qhangup the conv's queues and wake its waiters; the
/// slot's OWNERSHIP never changes (Fsprotoclone still requires
/// inuse == 0): the owner errors out and closes, and the slot frees at
/// ITS close.  Returns (whether any conv was hung up, the woken pids) —
/// the caller (conv_alloc) retries the inuse == 0 scan on true and wakes
/// the pids after the TABLES guard drops.  NEVER resets/hands out an
/// in-use slot: that aliased the victim's open fds onto the cloner's
/// fresh conversation (the victim's next read/write would operate on the
/// new owner's socket, and its eventual conv_close would close-reset the
/// live conversation).
pub(crate) fn tcp_gc(t: &mut conv::ConvTables) -> (bool, Vec<u64>) {
    // Find the stale convs (TABLES → STACK, the documented nesting).  The
    // scan covers both cores: a conv's socket
    // lives in its recorded core's SocketSet.
    let mut stale: Vec<usize> = Vec::new();
    {
        let node = LockNode::new();
        let g = stack::STACK.lock(&node);
        for (id, c) in t.table(Proto::Tcp).iter().enumerate() {
            if let Some(h) = c.sock
                && let Some(core) = g.core_ref(c.sel)
                && core.sockets.get::<tcp::Socket>(h).state() == tcp::State::Closed
            {
                stale.push(id);
            }
        }
    }
    if stale.is_empty() {
        return (false, Vec::new());
    }
    // localclose's qhangup + wake (the donor never frees the conv here):
    // the hangup marker errors every later read/write and the err file
    // carries the reason (the donor's Etimedout string).
    let mut pids: Vec<u64> = Vec::new();
    for id in &stale {
        let c = &mut t.table_mut(Proto::Tcp)[*id];
        let msg: Vec<u8> = b"connection timed out".to_vec();
        if c.hangup.is_none() {
            c.hangup = Some(msg.clone());
        }
        c.errq.push_back(msg);
        c.waiters.drain_into(&mut pids);
    }
    (true, pids)
}
