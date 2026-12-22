//! devip/medium.rs — the medium registry (contract §10; the donor's
//! `media[]` + `ipfindmedium`).  Registered: **loopback**, **null**, and
//! **ether** (backed by devether).
//!
//! - `bind loopback` — creates the loopback ipifc over the seam's
//!   `LoopbackDev` (the fixed-pool `Medium::Ip` Device, MTU 16384 —
//!   NEVER smoltcp's per-packet-allocating `phy::Loopback`): installs
//!   the seam's loopback core and prints the bound marker.
//! - `bind null` — errors EXACTLY `"cannot bind null device"`
//!   (nullmedium.c:9-13).  That error IS the null-medium contract: the
//!   name resolves, the bind fails.
//! - `bind ether <path>` — accepts indexed paths `#l0..3`,
//!   `/net/ether0..3`, or `ether0..3` (missing path defaults to 0);
//!   invalid shapes/indices error "unknown interface type".  Installs
//!   that interface's core over `EtherDev` and names it `etherN`.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use crate::Result;
use crate::mcslock::LockNode;

use super::stack;

/// The registered medium names.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum MediumKind {
    Loopback,
    Ether,
}

/// Is the name a REGISTERED medium (the donor's ipfindmedium-resolves
/// predicate — arp.rs's `add` medium check; note this is name resolution
/// only: `null` resolves here even though its BIND always fails)?
pub(crate) fn is_known(name: &[u8]) -> bool {
    matches!(name, b"loopback" | b"null" | b"ether")
}

/// Resolve a medium name (ipfindmedium): "loopback"/"ether" → the kind;
/// "null" → the null-medium error (the name RESOLVES — the bind is what
/// fails); anything else → "unknown interface type".
pub(crate) fn find(name: &[u8]) -> Result<MediumKind> {
    match name {
        b"loopback" => Ok(MediumKind::Loopback),
        b"ether" => Ok(MediumKind::Ether),
        b"null" => Err("cannot bind null device"),
        _ => Err("unknown interface type"),
    }
}

/// Parse the canonical ether interface name `etherN` (no leading zero,
/// N < MAX_ETHERS).  Used by the arp medium resolution path.
pub(crate) fn ether_name_index(name: &[u8]) -> Option<usize> {
    let rest = name.strip_prefix(b"ether")?;
    if rest.is_empty() || (rest.len() > 1 && rest[0] == b'0') {
        return None;
    }
    let mut v: usize = 0;
    for &b in rest {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(usize::from(b - b'0'))?;
    }
    (v < crate::netif::MAX_ETHERS).then_some(v)
}

/// Parse an indexed Ethernet bind path: `#l0..3`, `/net/ether0..3`, or
/// `ether0..3`.  A missing path defaults to interface 0; anything else
/// errors "unknown interface type".
pub(crate) fn parse_ether_path(path: Option<&[u8]>) -> Result<usize> {
    let Some(p) = path else { return Ok(0) };
    let rest = if let Some(r) = p.strip_prefix(b"#l") {
        r
    } else if let Some(r) = p.strip_prefix(b"/net/ether") {
        r
    } else if let Some(r) = p.strip_prefix(b"ether") {
        r
    } else {
        return Err("unknown interface type");
    };
    if rest.is_empty() || (rest.len() > 1 && rest[0] == b'0') {
        return Err("unknown interface type");
    }
    let mut v: usize = 0;
    for &b in rest {
        if !b.is_ascii_digit() {
            return Err("unknown interface type");
        }
        v = v
            .checked_mul(10)
            .and_then(|v| v.checked_add(usize::from(b - b'0')))
            .ok_or("unknown interface type")?;
    }
    if v >= crate::netif::MAX_ETHERS {
        return Err("unknown interface type");
    }
    Ok(v)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BindTarget {
    Loopback,
    Ether(usize),
}

/// Resolve a `bind <medium> [path]` request to a concrete target,
/// validating the path before any state changes or allocations.
pub(crate) fn resolve_bind(kind: MediumKind, path: Option<&[u8]>) -> Result<BindTarget> {
    match kind {
        MediumKind::Loopback => Ok(BindTarget::Loopback),
        MediumKind::Ether => Ok(BindTarget::Ether(parse_ether_path(path)?)),
    }
}

/// The medium's bind action: install the medium's seam core and name
/// the interface (the donor's `snprint(ifc->dev, "%s%d", medium->name,
/// c->x)`).  Returns the devname for the ipifc record.
pub(crate) fn bind_medium(target: BindTarget, conv_id: usize) -> Result<Vec<u8>> {
    match target {
        BindTarget::Loopback => {
            {
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if g.core.is_some() {
                    return Err("interface already bound");
                }
                g.core = Some(stack::StackCore::new_loopback(super::phyadapt::LoopbackDev::new()));
            }
            crate::println!("devip: medium loopback bound");
            let mut name = Vec::new();
            name.extend_from_slice(b"loopback");
            // snprint(ifc->dev, "%s%d", medium->name, c->x): the FULL
            // conversation number, not a single digit.
            name.extend_from_slice(&super::proto::dec(conv_id as u64));
            Ok(name)
        }
        BindTarget::Ether(ifindex) => {
            // The double-bind check BEFORE the conv allocation (never
            // leak fresh convs on the "interface already bound" arm).
            // The IFC slot check in ipifc.rs's bind fires first (it
            // holds the IFC lock across this call); this is the
            // defensive twin.
            {
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                if g.ether_bound_at(ifindex) {
                    return Err("interface already bound");
                }
            }
            // The adapter's construction (the netif conv machinery +
            // the published driver ops) OUTSIDE the stack cell (netif's
            // own locks; the seam never holds STACK across them).
            let dev = super::phyadapt::EtherDev::bind_if(ifindex)?;
            {
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                g.ethers[ifindex] = Some(stack::StackCore::new_ether(dev));
            }
            crate::println!("devip: medium ether{} bound #l{}", ifindex, ifindex);
            let mut name = Vec::new();
            name.extend_from_slice(b"ether");
            name.extend_from_slice(&super::proto::dec(ifindex as u64));
            Ok(name)
        }
    }
}

/// The medium's maxtu (contract §10: loopback 16 KiB —
/// loopbackmedium.c:11-13; ether 1514 — INCLUDES the 14-byte header).
pub(crate) fn maxtu(kind: MediumKind) -> u32 {
    match kind {
        MediumKind::Loopback => 16384,
        MediumKind::Ether => 1514,
    }
}

/// The medium's mintu (loopbackmedium's 0; ether's 60).
pub(crate) fn mintu(kind: MediumKind) -> u32 {
    match kind {
        MediumKind::Loopback => 0,
        MediumKind::Ether => 60,
    }
}
