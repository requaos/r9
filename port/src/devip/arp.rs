//! devip/arp.rs — the `/net/arp` view (contract §2's arp chapter + §12.5's
//! r9 mapping).  The table is DEVIP-OWNED and SNOOP-FED: smoltcp 0.14 has
//! NO public neighbor-cache accessor, so the ether adapter
//! (phyadapt.rs) parses ARP (ethertype 0x806) and NDP (ICMPv6 NS/NA
//! inside 0x86dd) frames passing through BOTH `receive()` and
//! `transmit()` with smoltcp's own wire codecs (never hand-rolled
//! offsets) and feeds entries here: `(ip→mac, OK)` on replies/
//! announcements, `(ip, WAIT)` when our own solicitations are observed
//! (the TX-side feedback).
//!
//! THE STATIC-ADD DIVERGENCE (one line, per contract §12.5's honesty
//! rule): in 9k, `arp add` injects into the REAL resolution path; here it
//! writes the VIEW table only — smoltcp's internal cache self-manages, so
//! a script that `arp add`s gets file-level success and no resolution
//! steering.
//!
//! The surface (arp.c:425-556): reads emit fixed 90-byte lines
//! `"%-6.6s %-8.8s %-40.40I %-32.32s\n"` (medium, state[OK|WAIT], ip,
//! mac); a non-legacy entry prints its interface as `ether0`..`ether3`,
//! while legacy `add ether` keeps the donor's `ether` label; a read with
//! `offset % 90 != 0` returns 0.  Entries are keyed per interface
//! (NCACHE=256 across the view, LRU, no timeout); writes are `flush` /
//! `add ether <ip> <mac>` / `add etherN <ip> <mac>` / `add <ip> <mac>`
//! (the 3-field form's route-mediated interface pick) / `del <ip>`.  The medium must name
//! one with ARP machinery — only ether has it this era (the donor's
//! `type->ares == nil` arm: `add loopback`/`add null` error "bad arp").

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use crate::dat::Chan;
use crate::mcslock::{Lock, LockNode};
use crate::Result;

use super::{format_ip, parse_ip, v4prefix_of};

/// NCACHE = 256 (arp.c:18) — the table bound; LRU eviction past it.
const NCACHE: usize = 256;

/// One view-table entry (the donor's Arpent's file-visible fields).
struct ArpEntry {
    ip: [u8; 16],
    mac: [u8; 6],
    /// state: true = OK, false = WAIT (the donor's arpstate[]).
    ok: bool,
    /// The receiving/owning `#l` interface index.
    ifindex: usize,
    /// Legacy `arp add ether` displays the historical 5-char label.
    legacy_ether: bool,
    /// The LRU stamp (the monotonic feed/write counter — never the wall
    /// clock; the table has no timeout semantics).
    last: u64,
}

fn medium_name(ifindex: usize) -> &'static [u8] {
    const NAMES: [&[u8]; crate::netif::MAX_ETHERS] =
        [b"ether0", b"ether1", b"ether2", b"ether3"];
    NAMES.get(ifindex).copied().unwrap_or(b"ether0")
}

struct ArpTable {
    entries: Vec<ArpEntry>,
    /// The monotonic stamp counter (the LRU time source).
    clock: u64,
}

static ARP: Lock<ArpTable> = Lock::new("deviparp", ArpTable { entries: Vec::new(), clock: 0 });

/// Insert-or-evict (LRU): at NCACHE the least-recently-stamped entry
/// dies (the donor's arpenter eviction shape).
fn insert(g: &mut ArpTable, e: ArpEntry) {
    if g.entries.len() >= NCACHE {
        let mut lru = 0;
        for (i, x) in g.entries.iter().enumerate() {
            if x.last < g.entries[lru].last {
                lru = i;
            }
        }
        g.entries.remove(lru);
    }
    g.entries.push(e);
}

/// Feed an entry: refresh the stamp on a hit (a reply completes a WAIT);
/// insert otherwise.  `mac` present → (ip→mac, OK); absent → (ip, WAIT).
fn feed(ifindex: usize, ip: [u8; 16], mac: Option<[u8; 6]>, legacy_ether: bool) {
    let node = LockNode::new();
    let mut g = ARP.lock(&node);
    g.clock += 1;
    let stamp = g.clock;
    if let Some(e) = g.entries.iter_mut().find(|e| e.ip == ip && e.ifindex == ifindex) {
        e.last = stamp;
        if let Some(m) = mac {
            e.mac = m;
            e.ok = true;
        }
        return;
    }
    let ok = mac.is_some();
    let e = ArpEntry {
        ip,
        mac: mac.unwrap_or([0; 6]),
        ok,
        ifindex,
        legacy_ether,
        last: stamp,
    };
    insert(&mut g, e);
}

/// The snoop feed for interface 0.
#[allow(dead_code)]
pub(crate) fn snoop_frame(frame: &[u8], tx: bool) {
    snoop_frame_if(0, frame, tx);
}

/// The snoop feed (phyadapt's ether adapter calls here from BOTH
/// receive() and transmit(); `tx` marks our own emissions — the TX-side
/// feedback that records our own solicitations as WAIT).  Parses the
/// frame with smoltcp's wire codecs (an allowed wire-codec use — never
/// a protocol engine, never a hand-rolled offset); an unparseable frame
/// is skipped silently (the frame itself still flows — the view is
/// observational, never a gate on delivery).
pub(crate) fn snoop_frame_if(ifindex: usize, frame: &[u8], tx: bool) {
    use smoltcp::wire::{
        ArpOperation, ArpPacket, ArpRepr, EthernetFrame, EthernetProtocol, Icmpv6Packet, Icmpv6Repr,
        IpProtocol, Ipv6Packet, NdiscRepr,
    };
    use smoltcp::phy::ChecksumCapabilities;
    let Ok(ef) = EthernetFrame::new_checked(frame) else { return };
    match ef.ethertype() {
        EthernetProtocol::Arp => {
            let Ok(pkt) = ArpPacket::new_checked(ef.payload()) else { return };
            let Ok(ArpRepr::EthernetIpv4 {
                operation,
                source_hardware_addr,
                source_protocol_addr,
                target_protocol_addr,
                ..
            }) = ArpRepr::parse(&pkt)
            else {
                return;
            };
            let spa = v4prefix_of(&source_protocol_addr.octets());
            match operation {
                // A reply/announcement: learn the sender (the donor's
                // arpenter learns from any arp packet's sender fields).
                ArpOperation::Reply => feed(ifindex, spa, Some(source_hardware_addr.0), false),
                ArpOperation::Request => {
                    if source_protocol_addr == target_protocol_addr {
                        // The gratuitous announcement (spa == tpa —
                        // sendgarp's shape): record the announcer.
                        feed(ifindex, spa, Some(source_hardware_addr.0), false);
                    } else if tx {
                        // Our own solicitation: the TARGET is pending
                        // (WAIT) until a reply completes it.
                        feed(ifindex, v4prefix_of(&target_protocol_addr.octets()), None, false);
                    } else {
                        // Someone else's solicitation: learn the sender.
                        feed(ifindex, spa, Some(source_hardware_addr.0), false);
                    }
                }
                _ => {} // ArpOperation is #[non_exhaustive]
            }
        }
        EthernetProtocol::Ipv6 => {
            let Ok(v6) = Ipv6Packet::new_checked(ef.payload()) else { return };
            if v6.next_header() != IpProtocol::Icmpv6 {
                return;
            }
            let Ok(icmp) = Icmpv6Packet::new_checked(v6.payload()) else { return };
            // The wire frames carry valid checksums (smoltcp computes
            // ours; slirp's are computed too) — parse with checksum
            // validation on (the codec's shape).
            let Ok(repr) =
                Icmpv6Repr::parse(&v6.src_addr(), &v6.dst_addr(), &icmp, &ChecksumCapabilities::default())
            else {
                return;
            };
            match repr {
                Icmpv6Repr::Ndisc(NdiscRepr::NeighborSolicit { target_addr, lladdr }) => {
                    if tx {
                        // Our own NS: the target is pending.
                        feed(ifindex, target_addr.octets(), None, false);
                    } else if let Some(ll) = lladdr {
                        // Someone else's NS carrying a source-lladdr
                        // option: learn the solicitor (keyed by the v6
                        // SOURCE address, not the target).
                        if let Ok(mac) = <[u8; 6]>::try_from(ll.as_bytes()) {
                            feed(ifindex, v6.src_addr().octets(), Some(mac), false);
                        }
                    }
                }
                Icmpv6Repr::Ndisc(NdiscRepr::NeighborAdvert { target_addr, lladdr, .. }) => {
                    // An NA: the target is resolved at its target-lladdr.
                    if let Some(ll) = lladdr
                        && let Ok(mac) = <[u8; 6]>::try_from(ll.as_bytes())
                    {
                        feed(ifindex, target_addr.octets(), Some(mac), false);
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// The read (contract §2's arp chapter): fixed 90-byte lines; the
/// `offset % 90 != 0` gate returns 0 (arp.c:520-556).  `offset` u64::MAX
/// uses + advances the chan's streaming offset (the pread convention).
pub(crate) fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let off = if offset == u64::MAX { c.offset } else { offset };
    if off % 90 != 0 {
        return Ok(0);
    }
    // arpread works in WHOLE 90-byte lines: len /= Alinelen, so a short
    // buffer that cannot hold one line reads nothing.
    let lines = buf.len() / 90;
    if lines == 0 {
        return Ok(0);
    }
    let content = content();
    let start = (off as usize).min(content.len());
    let avail = &content[start..];
    let n = avail.len().min(lines * 90);
    buf[..n].copy_from_slice(&avail[..n]);
    if offset == u64::MAX {
        c.offset += n as u64;
    }
    Ok(n as u64)
}

/// The read content: one 90-byte `"%-6.6s %-8.8s %-40.40I %-32.32s\n"`
/// line per entry (medium, state, ip, mac).
fn content() -> Vec<u8> {
    let node = LockNode::new();
    let g = ARP.lock(&node);
    let mut out = Vec::new();
    for e in &g.entries {
        let mut line = Vec::new();
        let medium = if e.legacy_ether { b"ether".as_slice() } else { medium_name(e.ifindex) };
        line.extend_from_slice(&super::pad_right(medium, 6));
        line.push(b' ');
        line.extend_from_slice(&super::pad_right(if e.ok { b"OK" } else { b"WAIT" }, 8));
        line.push(b' ');
        line.extend_from_slice(&super::pad_right(&format_ip(&e.ip), 40));
        line.push(b' ');
        let mut mac = Vec::new();
        for (i, &b) in e.mac.iter().enumerate() {
            if i > 0 {
                mac.push(b':');
            }
            mac.extend_from_slice(&super::hex2(b));
        }
        line.extend_from_slice(&super::pad_right(&mac, 32));
        line.push(b'\n');
        // The line is 90 bytes by construction (6+1+8+1+40+1+32+1).
        line.resize(90, b' ');
        out.extend_from_slice(&line[..90]);
    }
    out
}

/// The write (arp.c:425-516): `flush` / `add ether <ip> <mac>` /
/// `add <ip> <mac>` / `del <ip>`.
///
/// §12.5's divergence, honestly: `add` writes the VIEW only — no
/// resolution steering (smoltcp's cache self-manages).  The 3-field
/// form's medium pick is route-mediated (the donor's shape): no route →
/// "Destination unreachable"; a route picks the era's ether medium (the
/// only one with ARP machinery — `ares == nil` for loopback/null maps
/// to "bad arp", the donor's exact arm).
pub(crate) fn write(buf: &[u8]) -> Result<u64> {
    let n = buf.len();
    // The donor's cmdbuf bound.
    let text = &buf[..n.min(63)];
    let fields: Vec<&[u8]> = text
        .split(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        .filter(|w| !w.is_empty())
        .collect();
    if fields.is_empty() {
        return Err("bad arp");
    }
    match fields[0] {
        b"flush" => {
            let node = LockNode::new();
            let mut g = ARP.lock(&node);
            g.entries.clear();
            Ok(n as u64)
        }
        b"add" => {
            let (ip_s, mac_s, ifindex, legacy) = match fields.len() {
                3 => {
                    // The 3-field form: the medium pick is route-mediated
                    // (the donor's v4lookup/v6lookup → r->ifc->medium).
                    let ip = parse_ip(fields[1]).ok_or("bad ip address syntax")?;
                    let Some(r) = super::route::lookup(&ip) else {
                        return Err("Destination unreachable");
                    };
                    // A found route to a real address rides the ether
                    // medium this era (the only one with ares); the
                    // ether ifc must be bound.
                    let ifindex = match r.ifindex {
                        Some(i) if super::ipifc::ether_bound_if(i) => i,
                        Some(_) => return Err("bad arp"),
                        None if !r.ifc_id.is_some() && super::ipifc::ether_bound() => 0,
                        None if super::ipifc::ether_bound() => 0,
                        None => return Err("bad arp"),
                    };
                    (fields[1], fields[2], ifindex, false)
                }
                4 => {
                    // The documented form: the medium name must resolve
                    // (ipfindmedium, nil → Ebadarp) AND carry ARP
                    // machinery (the donor's `type->ares == nil` arm —
                    // only ether has it this era).
                    let (ifindex, legacy) = if fields[1] == b"ether" {
                        let ip = parse_ip(fields[2]).ok_or("bad ip address syntax")?;
                        let r = super::route::lookup(&ip);
                        let idx = r.as_ref().and_then(|r| r.ifindex).unwrap_or(0);
                        (idx, idx == 0 && r.is_none())
                    } else if let Some(i) = super::medium::ether_name_index(fields[1]) {
                        (i, false)
                    } else if super::medium::is_known(fields[1]) {
                        return Err("bad arp"); // ares == nil on loopback/null
                    } else {
                        return Err("bad arp");
                    };
                    (fields[2], fields[3], ifindex, legacy)
                }
                _ => return Err("bad arg in system call"),
            };
            let ip = parse_ip(ip_s).ok_or("bad ip address syntax")?;
            let mac = parse_mac(mac_s).ok_or("bad arp")?;
            feed(ifindex, ip, Some(mac), legacy);
            Ok(n as u64)
        }
        b"del" => {
            if fields.len() != 2 {
                return Err("bad arg in system call");
            }
            let ip = parse_ip(fields[1]).ok_or("bad ip address syntax")?;
            let node = LockNode::new();
            let mut g = ARP.lock(&node);
            g.entries.retain(|e| e.ip != ip);
            Ok(n as u64)
        }
        _ => Err("bad arp"),
    }
}

/// Parse a colon-separated MAC (aa:bb:cc:dd:ee:ff) — the donor's
/// parsemac with maclen 6 (variable-width hex fields, the donor's
/// strtoul shape).
fn parse_mac(s: &[u8]) -> Option<[u8; 6]> {
    let mut out = [0u8; 6];
    let parts: Vec<&[u8]> = s.split(|&b| b == b':').collect();
    if parts.len() != 6 {
        return None;
    }
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || p.len() > 2 {
            return None;
        }
        let mut v: u8 = 0;
        for &b in p.iter() {
            let d = match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => return None,
            };
            v = v.checked_mul(16)?.checked_add(d)?;
        }
        out[i] = v;
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Host tests serialize access to the global ARP table.
// ---------------------------------------------------------------------------

/// Flush every neighbor-view entry.
#[allow(dead_code)]
pub(crate) fn flush_all() {
    let node = LockNode::new();
    let mut g = ARP.lock(&node);
    g.entries.clear();
}

/// Flush interface `ifindex`'s neighbor-view entries only.
pub(crate) fn flush_if(ifindex: usize) {
    let node = LockNode::new();
    let mut g = ARP.lock(&node);
    g.entries.retain(|e| e.ifindex != ifindex);
}

/// Completed IPv4 neighbor-view entries on `ifindex` (ip, mac).
pub(crate) fn resolved_v4_if(ifindex: usize) -> Vec<([u8; 4], [u8; 6])> {
    let node = LockNode::new();
    let g = ARP.lock(&node);
    g.entries
        .iter()
        .filter(|e| e.ifindex == ifindex && e.ok)
        .filter_map(|e| super::v4_of(&e.ip).map(|ip| (ip, e.mac)))
        .collect()
}

/// Whether the view has a completed entry for `ip`.
pub(crate) fn is_resolved(ip: &[u8; 16]) -> bool {
    let node = LockNode::new();
    let g = ARP.lock(&node);
    g.entries.iter().any(|e| &e.ip == ip && e.ok)
}

/// Flush the view table (pin setup — the static survives across pins).
#[cfg(test)]
pub(crate) fn test_flush() {
    let node = LockNode::new();
    let mut g = ARP.lock(&node);
    g.entries.clear();
}

/// The entry for an address: (mac, ok) — the pin's feed assertion.
#[cfg(test)]
pub(crate) fn test_lookup(ip: &[u8; 16]) -> Option<([u8; 6], bool)> {
    let node = LockNode::new();
    let g = ARP.lock(&node);
    g.entries
        .iter()
        .find(|e| &e.ip == ip)
        .map(|e| (e.mac, e.ok))
}

/// The entry for an address on a specific interface.
#[cfg(test)]
pub(crate) fn test_lookup_if(ifindex: usize, ip: &[u8; 16]) -> Option<([u8; 6], bool)> {
    let node = LockNode::new();
    let g = ARP.lock(&node);
    g.entries
        .iter()
        .find(|e| e.ifindex == ifindex && &e.ip == ip)
        .map(|e| (e.mac, e.ok))
}

/// Seed the view table (pin setup).
#[cfg(test)]
pub(crate) fn test_seed(ip: [u8; 4], mac: [u8; 6]) {
    test_seed_if(0, ip, mac);
}

/// Seed interface `ifindex`'s view table (pin setup).
#[cfg(test)]
pub(crate) fn test_seed_if(ifindex: usize, ip: [u8; 4], mac: [u8; 6]) {
    let mut v6 = [0u8; 16];
    v6[10] = 0xff;
    v6[11] = 0xff;
    v6[12..16].copy_from_slice(&ip);
    let node = LockNode::new();
    let mut g = ARP.lock(&node);
    g.entries.push(ArpEntry { ip: v6, mac, ok: true, ifindex, legacy_ether: false, last: 1 });
}

/// The entry count (the pin's table assertions).
#[cfg(test)]
pub(crate) fn test_len() -> usize {
    let node = LockNode::new();
    ARP.lock(&node).entries.len()
}
