//! devip/route.rs — the `/net/iproute` route forest (contract §2's
//! iproute chapter; the donor's `sys/src/9k/ip/iproute.c` — read-only
//! semantics reference, never copied).
//!
//! THE TABLE: devip-owned tagged entries (the donor's route structs carry
//! the file-visible fields: target/mask/nexthop, the version arm `4`/`6`,
//! the `i`/`u`/`b`/`m`/`p` flags, the ≤4-char tag bound by the `tag`
//! verb).  Lookup is LONGEST-MASK match (`dst AND mask == target`; the
//! longest mask wins — routetype's walk shape).
//!
//! THE SMOLTCP MIRROR (contract §2's `add` verb mapping): a DEFAULT route
//! (target and mask both all-zero) mirrors into the seam's smoltcp
//! `Routes` (`add_default_ipv4_route` / `add_default_ipv6_route`;
//! `remove` of a default mirrors out).  Non-default routes are the
//! devip-owned record only (smoltcp's socket dispatch consults its own
//! Routes for the gateway; on-link prefixes ride the interface's
//! address's prefix — the loopback era's single-subnet shape).  The
//! mirror never panics across the file boundary: a full smoltcp route
//! storage maps to a devip error (the panic-boundary rule).
//!
//! THE VERBS (iproute.c:802-880): `flush [tag]` / `tag <string>` /
//! `add <target> <mask> <nexthop> [etherN]` (replace on same
//! target+mask+interface; a default's interface is resolved by matching
//! the gateway against interface local routes unless named explicitly) /
//! `remove <target> <mask> [etherN|<nexthop>]` (a selector removes only
//! exact matches; a bare remove drops one matching route, deterministically
//! the least-preferred, preserving a higher-priority default) /
//! `prefer [etherN ...]` (override
//! default/interface tie priority; bare `prefer` clears it) /
//! `route <target>` (console-print the chosen route — the debugging aid).
//! A plain flush removes every non-interface route; a tagged flush
//! removes only routes carrying that tag; the interface (`Rifc`) routes
//! always survive.  Defaults tie-break by `prefer`, wired over wireless,
//! then lower interface index.  The read emits the
//! contract's line format: `"%-15I %-4M %-15I %4.4s %4.4s %3s\n"`
//! (target mask nexthop flags tag ifc) with the ifc column RIGHT-aligned
//! (%3s: `"  -"` when no interface, the conv number otherwise).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use smoltcp::wire::{Ipv4Address, Ipv6Address};

use crate::mcslock::{Lock, LockNode};
use crate::Result;

use super::{format_ip, format_mask, mask_ip, parse_ip, parse_ipmask, stack, v4_of, v4prefix_of};

const MAX_ETHERS: usize = crate::netif::MAX_ETHERS;

/// The routetype flag class (routetype's Rv4|Ri|Ru/Rb/Rm bits).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A routewrite route: version char only (the donor's type 0).
    Plain,
    /// Local unicast (addselfcache's Runi, ipifc's local route).
    Uni,
    /// Broadcast (Rbcast).
    Bcast,
    /// Multicast (Rmulti).
    Multi,
}

/// One route (the file-visible fields).
#[derive(Clone)]
pub(crate) struct Route {
    pub(crate) target: [u8; 16],
    pub(crate) mask: [u8; 16],
    pub(crate) nexthop: [u8; 16],
    /// v4 route (the `4` flag) vs v6 (`6`).
    pub(crate) v4: bool,
    /// Interface conv id for the `i` flag / last column (`ifc`), set for
    /// ipifc add's routes and for routewrite routes resolved to an
    /// owning interface.
    pub(crate) ifc_id: Option<usize>,
    /// Outgoing Ethernet interface index, when known.  An interface
    /// route with `ifc_id` set and `ifindex` None belongs to loopback.
    pub(crate) ifindex: Option<usize>,
    /// True for ipifc-owned local/self routes (`Rifc`); routewrite
    /// defaults carry `ifc_id` for display but are not Rifc routes.
    pub(crate) rifc: bool,
    pub(crate) kind: Kind,
    /// The originating tag (the `tag` verb's binding).
    pub(crate) tag: [u8; 4],
    /// The link/ref count for the shared self-cache routes: the last
    /// remove drops the entry (the donor's Iplink ref).
    pub(crate) refs: u32,
}

struct RouteTable {
    routes: Vec<Route>,
    /// Route tag defaults to "none". Unlike the donor's per-fd IPaux,
    /// the tag is shared by the stack.
    tag: [u8; 4],
}

static ROUTES: Lock<RouteTable> = Lock::new("deviproute", RouteTable { routes: Vec::new(), tag: *b"none" });

struct PreferState {
    order: [usize; MAX_ETHERS],
    len: usize,
}

static PREFER: Lock<PreferState> =
    Lock::new("deviprouteprefer", PreferState { order: [0; MAX_ETHERS], len: 0 });

/// Deterministic interface priority for route tie-breaks and default
/// interface selection: configured `prefer` order first, then wired
/// before wireless, then lower interface index.
pub(crate) fn iface_priority(index: usize) -> (u32, u8, usize) {
    let pref_rank = {
        let node = LockNode::new();
        let g = PREFER.lock(&node);
        match g.order[..g.len].iter().position(|&i| i == index) {
            Some(pos) => pos as u32,
            None => g.len as u32,
        }
    };
    let media_rank = match crate::netif::media_of(index) {
        Ok(crate::netif::Media::Wired) => 0,
        Ok(crate::netif::Media::Wireless) => 1,
        Err(_) => 2,
    };
    (pref_rank, media_rank, index)
}

fn route_priority(r: &Route) -> (u32, u8, usize) {
    match r.ifindex {
        Some(i) => iface_priority(i),
        None if r.ifc_id.is_some() => (0, 0, 0),
        None => (u32::MAX, u8::MAX, usize::MAX),
    }
}

/// The mask's prefix length (the longest-match key): count leading 1
/// bits; a non-contiguous mask counts its leading run (the donor's
/// formider shape — longest match is by prefix length).
fn mask_len(mask: &[u8; 16]) -> usize {
    // A v4-MAPPED mask counts its 4-byte tail's prefix (the v4prefix
    // marker's 0xff 0xff bytes are NOT mask bits); a v6 mask counts the
    // whole 16 bytes.  Non-contiguous masks count their leading run.
    let bytes: &[u8] = if super::is_v4(mask) { &mask[12..16] } else { mask };
    let mut n = 0;
    'outer: for &b in bytes {
        for i in 0..8 {
            if b & (0x80 >> i) != 0 {
                n += 1;
            } else {
                break 'outer;
            }
        }
    }
    n
}

/// The longest-mask match (`dst AND mask == target`; the donor's route
/// lookup).  Ties on prefix length are resolved by interface priority:
/// configured preference, wired over wireless, lower interface index.
/// Returns the winning route (with its interface info).
pub(crate) fn lookup(target: &[u8; 16]) -> Option<Route> {
    let node = LockNode::new();
    let g = ROUTES.lock(&node);
    let mut best: Option<&Route> = None;
    let target_v4 = v4_of(target).is_some();
    for r in &g.routes {
        if r.v4 != target_v4 {
            continue;
        }
        if mask_ip(target, &r.mask) == r.target {
            let better = match best {
                None => true,
                Some(b) => {
                    let rl = mask_len(&r.mask);
                    let bl = mask_len(&b.mask);
                    rl > bl || (rl == bl && route_priority(r) < route_priority(b))
                }
            };
            if better {
                best = Some(r);
            }
        }
    }
    best.cloned()
}

/// Is the route the DEFAULT?  The all-zero mask in EITHER spelling
/// (16-byte all-zero or the v4-mapped zero — parse_ip("0.0.0.0") yields
/// the v4-mapped form whose marker bytes are 0xff 0xff, so a naive
/// all-zero compare never fires for the written form).
fn is_default(target: &[u8; 16], mask: &[u8; 16]) -> bool {
    let zero_v4 = v4prefix_of(&[0, 0, 0, 0]);
    let zeroish = |a: &[u8; 16]| a.iter().all(|&b| b == 0) || a == &zero_v4;
    zeroish(target) && zeroish(mask)
}

#[derive(Clone, Copy)]
struct DefaultRec {
    v4: bool,
    nexthop: [u8; 16],
    ifindex: Option<usize>,
}

fn default_records() -> Vec<DefaultRec> {
    let node = LockNode::new();
    let g = ROUTES.lock(&node);
    g.routes
        .iter()
        .filter(|r| is_default(&r.target, &r.mask))
        .map(|r| DefaultRec { v4: r.v4, nexthop: r.nexthop, ifindex: r.ifindex })
        .collect()
}

fn apply_core_defaults(core: &mut stack::StackCore, v4_nh: Option<[u8; 16]>, v6_nh: Option<[u8; 16]>) -> Result<()> {
    match v4_nh {
        Some(nh) if !nh.iter().all(|&b| b == 0) => {
            if let Some(gw) = v4_of(&nh) {
                core.iface
                    .routes_mut()
                    .add_default_ipv4_route(Ipv4Address::from(gw))
                    .map_err(|_| "no free devices")?;
                core.mirrored_default_v4 = true;
            }
        }
        _ => {
            if core.mirrored_default_v4 {
                core.iface.routes_mut().remove_default_ipv4_route();
                core.mirrored_default_v4 = false;
            }
        }
    }
    match v6_nh {
        Some(nh) if !nh.iter().all(|&b| b == 0) => {
            let mut gw6 = [0u8; 16];
            gw6.copy_from_slice(&nh);
            core.iface
                .routes_mut()
                .add_default_ipv6_route(Ipv6Address::from(gw6))
                .map_err(|_| "no free devices")?;
            core.mirrored_default_v6 = true;
        }
        _ => {
            if core.mirrored_default_v6 {
                core.iface.routes_mut().remove_default_ipv6_route();
                core.mirrored_default_v6 = false;
            }
        }
    }
    Ok(())
}

/// Synchronize smoltcp's per-core default routes with the devip route
/// table.  Each bound Ethernet core mirrors its own interface's defaults;
/// a pre-bind/interface-less default lands on the preferred bound
/// Ethernet core (or loopback when only loopback is bound).  Removing an
/// interface's default removes it from that core only.
pub(crate) fn sync_default_routes() -> Result<()> {
    let defaults = default_records();
    let node = LockNode::new();
    let mut g = stack::STACK.lock(&node);
    let mut bound = [false; MAX_ETHERS];
    for (i, slot) in g.ethers.iter().enumerate() {
        bound[i] = slot.is_some();
    }
    let preferred = {
        let mut best: Option<(usize, (u32, u8, usize))> = None;
        for (i, &present) in bound.iter().enumerate() {
            if present {
                let rank = iface_priority(i);
                if best.map_or(true, |(_, r)| rank < r) {
                    best = Some((i, rank));
                }
            }
        }
        best.map(|(i, _)| i)
    };
    let mut eth_defaults: [[Option<[u8; 16]>; 2]; MAX_ETHERS] = [[None; 2]; MAX_ETHERS];
    let mut eth_has = [false; 2];
    for d in &defaults {
        if let Some(i) = d.ifindex
            && i < MAX_ETHERS
            && bound[i]
        {
            let fam = usize::from(!d.v4);
            eth_defaults[i][fam] = Some(d.nexthop);
            eth_has[fam] = true;
        }
    }
    let mut lb_defaults: [Option<[u8; 16]>; 2] = [None; 2];
    for d in &defaults {
        if d.ifindex.is_some() {
            continue;
        }
        let fam = usize::from(!d.v4);
        if eth_has[fam] {
            continue;
        }
        if let Some(i) = preferred {
            eth_defaults[i][fam] = Some(d.nexthop);
        } else {
            lb_defaults[fam] = Some(d.nexthop);
        }
    }
    let mut err = Ok(());
    if let Some(core) = g.core.as_mut() {
        if let Err(e) = apply_core_defaults(core, lb_defaults[0], lb_defaults[1]) {
            err = Err(e);
        }
    }
    for i in 0..MAX_ETHERS {
        if let Some(core) = g.ethers[i].as_mut() {
            if let Err(e) = apply_core_defaults(core, eth_defaults[i][0], eth_defaults[i][1]) {
                if err.is_ok() {
                    err = Err(e);
                }
            }
        }
    }
    err
}

/// Resolve a gateway against the interface local routes (longest match)
/// to pick the outgoing interface (and owning ipifc conv id) for a
/// routewrite default.
fn gateway_iface(g: &RouteTable, nexthop: &[u8; 16]) -> Option<(Option<usize>, Option<usize>)> {
    let mut best: Option<&Route> = None;
    let nexthop_v4 = v4_of(nexthop).is_some();
    for r in &g.routes {
        if r.v4 != nexthop_v4 || r.ifc_id.is_none() || is_default(&r.target, &r.mask) {
            continue;
        }
        if mask_ip(nexthop, &r.mask) != r.target {
            continue;
        }
        let better = match best {
            None => true,
            Some(b) => {
                let rl = mask_len(&r.mask);
                let bl = mask_len(&b.mask);
                rl > bl || (rl == bl && route_priority(r) < route_priority(b))
            }
        };
        if better {
            best = Some(r);
        }
    }
    best.map(|r| (r.ifc_id, r.ifindex))
}

/// Owning ipifc conv id for an explicitly named Ethernet interface.
fn ifc_for_ifindex(g: &RouteTable, ifindex: usize) -> Option<usize> {
    g.routes
        .iter()
        .find(|r| r.ifc_id.is_some() && r.ifindex == Some(ifindex) && !is_default(&r.target, &r.mask))
        .or_else(|| g.routes.iter().find(|r| r.ifc_id.is_some() && r.ifindex == Some(ifindex)))
        .and_then(|r| r.ifc_id)
}

/// Insert-or-refcount (the shared self-cache routes: one entry per
/// target+mask+interface, the last remove drops it — the donor's Iplink
/// ref).
fn add_ref(
    target: [u8; 16],
    mask: [u8; 16],
    nexthop: [u8; 16],
    ifc_id: Option<usize>,
    ifindex: Option<usize>,
    kind: Kind,
) -> Result<()> {
    let v4 = v4_of(&target).is_some();
    let mut added = false;
    {
        let node = LockNode::new();
        let mut g = ROUTES.lock(&node);
        if let Some(r) = g
            .routes
            .iter_mut()
            .find(|r| r.target == target && r.mask == mask && r.ifindex == ifindex)
        {
            r.refs = r.refs.saturating_add(1);
            if r.ifc_id.is_none() {
                r.ifc_id = ifc_id;
            }
        } else {
            // ipifc's v4addroute/v6addroute pass the static "ifc " tag
            // (ipifc.c:61), never the routewrite fd's tag.
            g.routes.push(Route {
                target,
                mask,
                nexthop,
                v4,
                ifc_id,
                ifindex,
                rifc: true,
                kind,
                tag: *b"ifc ",
                refs: 1,
            });
            added = true;
        }
    }
    if added && is_default(&target, &mask) {
        sync_default_routes()?;
    }
    Ok(())
}

/// An interface route (ipifc's local/self entries): refcounted.
pub(crate) fn add(
    target: [u8; 16],
    mask: [u8; 16],
    nexthop: [u8; 16],
    ifc_id: Option<usize>,
    ifindex: Option<usize>,
) -> Result<()> {
    add_ref(target, mask, nexthop, ifc_id, ifindex, Kind::Uni)
}

/// A self-cache host route (addselfcache's Runi/Rbcast/Rmulti arm).
pub(crate) fn add_self(
    target: [u8; 16],
    mask: [u8; 16],
    nexthop: [u8; 16],
    ifc_id: Option<usize>,
    ifindex: Option<usize>,
    kind: Kind,
) -> Result<()> {
    add_ref(target, mask, nexthop, ifc_id, ifindex, kind)
}

/// The routewrite `add` (replace on the same target+mask+interface; the
/// donor's v4addroute/v6addroute shape; an all-ones v4 mask is Rbcast,
/// everything else is the version-only type 0).
fn add_plain(
    target: [u8; 16],
    mask: [u8; 16],
    nexthop: [u8; 16],
    explicit_ifindex: Option<usize>,
) -> Result<()> {
    let v4 = v4_of(&target).is_some();
    let allones = v4 && {
        let v4mapped = v4prefix_of(&[255, 255, 255, 255]);
        mask == v4mapped || mask == [0xff; 16]
    };
    let kind = if allones { Kind::Bcast } else { Kind::Plain };
    let is_def = is_default(&target, &mask);
    {
        let node = LockNode::new();
        let mut g = ROUTES.lock(&node);
        let (ifc_id, ifindex) = match explicit_ifindex {
            Some(i) => (ifc_for_ifindex(&g, i), Some(i)),
            None if is_def => match gateway_iface(&g, &nexthop) {
                Some((ifc, idx)) => (ifc, idx),
                None => (None, None),
            },
            None => (None, None),
        };
        let tag = g.tag;
        g.routes
            .retain(|r| !(r.target == target && r.mask == mask && r.ifindex == ifindex));
        g.routes.push(Route {
            target,
            mask,
            nexthop,
            v4,
            ifc_id,
            ifindex,
            rifc: false,
            kind,
            tag,
            refs: 1,
        });
    }
    if is_def {
        sync_default_routes()?;
    }
    Ok(())
}

/// Which matching route(s) a routewrite `remove` names.
pub(crate) enum RemoveSelector {
    /// Bare `remove <target> <mask>`: drop exactly one matching route,
    /// deterministically the least-preferred one (reverse lookup
    /// priority), so a legacy two-field remove cannot silently destroy
    /// another interface's higher-priority default.
    Any,
    /// `remove <target> <mask> etherN`: drop matches on that interface.
    Ifindex(usize),
    /// `remove <target> <mask> <nexthop>`: drop matches via that gateway.
    Nexthop([u8; 16]),
}

/// The route remove (routewrite's remove arm: force, no refcount).
pub(crate) fn remove(target: [u8; 16], mask: [u8; 16], selector: RemoveSelector) {
    let mut removed_default = false;
    {
        let node = LockNode::new();
        let mut g = ROUTES.lock(&node);
        match selector {
            RemoveSelector::Any => {
                let mut victim: Option<(usize, (u32, u8, usize))> = None;
                for (idx, r) in g.routes.iter().enumerate() {
                    if r.target != target || r.mask != mask {
                        continue;
                    }
                    let pr = route_priority(r);
                    if victim.map_or(true, |(_, br)| pr >= br) {
                        victim = Some((idx, pr));
                    }
                }
                if let Some((idx, _)) = victim {
                    g.routes.remove(idx);
                    removed_default = is_default(&target, &mask);
                }
            }
            RemoveSelector::Ifindex(i) => {
                let before = g.routes.len();
                g.routes.retain(|r| {
                    !(r.target == target && r.mask == mask && r.ifindex == Some(i))
                });
                removed_default = is_default(&target, &mask) && g.routes.len() != before;
            }
            RemoveSelector::Nexthop(nh) => {
                let before = g.routes.len();
                g.routes.retain(|r| {
                    !(r.target == target && r.mask == mask && r.nexthop == nh)
                });
                removed_default = is_default(&target, &mask) && g.routes.len() != before;
            }
        }
    }
    if removed_default {
        let _ = sync_default_routes();
    }
}

/// The interface remove (ipifcremlifc/addselfcache's refcount arm).
pub(crate) fn remove_ref(target: [u8; 16], mask: [u8; 16], ifindex: Option<usize>) {
    let mut last = false;
    {
        let node = LockNode::new();
        let mut g = ROUTES.lock(&node);
        if let Some(pos) = g
            .routes
            .iter()
            .position(|r| r.target == target && r.mask == mask && r.ifindex == ifindex)
        {
            if g.routes[pos].refs > 1 {
                g.routes[pos].refs -= 1;
            } else {
                g.routes.remove(pos);
                last = true;
            }
        }
    }
    if last && is_default(&target, &mask) {
        let _ = sync_default_routes();
    }
}

/// Drop every plain (non-interface) route bound to an unbound Ethernet
/// interface and resynchronize the smoltcp default mirrors.
pub(crate) fn remove_interface_ifindex(ifindex: usize) {
    {
        let node = LockNode::new();
        let mut g = ROUTES.lock(&node);
        g.routes.retain(|r| !(!r.rifc && r.ifindex == Some(ifindex)));
    }
    let _ = sync_default_routes();
}

/// Replay/synchronize defaults with the currently bound cores.  Copy the
/// next hops under ROUTES and release it before acquiring STACK.  A full
/// smoltcp table leaves the devip record in place and emits a netlog note
/// without failing the bind.
pub(crate) fn replay_default_routes() {
    if let Err(e) = sync_default_routes() {
        super::netlog::emit(
            super::netlog::LOG_IP,
            alloc::format!(
                "devip: default-route replay at bind failed ({e}); the record stands"
            )
            .into_bytes(),
        );
    }
}

/// The read content (contract §2): one line per route,
/// `"%-15I %-4M %-15I %4.4s %4.4s %3s\n"` (target mask nexthop flags tag
/// ifc).  The flags string is the donor's 4-byte routetype buffer; the
/// ifc column is `%3s` — RIGHT-aligned, `"  -"` for a route with no
/// interface.
pub(crate) fn content() -> Vec<u8> {
    let node = LockNode::new();
    let g = ROUTES.lock(&node);
    let mut out = Vec::new();
    for r in &g.routes {
        out.extend_from_slice(&pad_right(&format_ip(&r.target), 15));
        out.push(b' ');
        out.extend_from_slice(&pad_right(&format_mask(&r.mask), 4));
        out.push(b' ');
        out.extend_from_slice(&pad_right(&format_ip(&r.nexthop), 15));
        out.push(b' ');
        // routetype writes four bytes: version, i, u/b/m, then p/space.
        let mut flags = [b' '; 4];
        flags[0] = if r.v4 { b'4' } else { b'6' };
        let mut at = 1;
        if r.ifc_id.is_some() {
            flags[at] = b'i';
            at += 1;
        }
        flags[at] = match r.kind {
            Kind::Uni => b'u',
            Kind::Bcast => b'b',
            Kind::Multi => b'm',
            Kind::Plain => b' ',
        };
        out.extend_from_slice(&flags);
        out.push(b' ');
        out.extend_from_slice(&pad_right(&r.tag, 4));
        out.push(b' ');
        let ifc: Vec<u8> = match r.ifc_id {
            Some(id) => super::proto::dec(id as u64),
            None => b"-".to_vec(),
        };
        out.extend_from_slice(&pad_left(&ifc, 3));
        out.push(b'\n');
    }
    out
}

/// Parse an interface selector (`ether0`..`ether3`) for route verbs.
fn parse_iface_name(s: &[u8]) -> Option<usize> {
    super::medium::ether_name_index(s)
}

/// The write verbs (contract §2): `flush [tag]` / `tag <string>` /
/// `add <target> <mask> <nexthop> [etherN]` /
/// `remove <target> <mask> [etherN]` / `prefer [etherN ...]` /
/// `route <target>` (the console-print debug aid — longest-match now,
/// matching the donor's lookup).
pub(crate) fn ctl(buf: &[u8]) -> Result<u64> {
    let n = buf.len();
    let text = &buf[..n.min(63)];
    let fields: Vec<&[u8]> = text
        .split(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        .filter(|w| !w.is_empty())
        .collect();
    if fields.is_empty() {
        return Err("bad arg in system call");
    }
    match fields[0] {
        b"flush" => {
            // A tag argument restricts the flush to its 4-char prefix;
            // Rifc routes always survive (routeflush's (r->type&Rifc)==0
            // arm).  The smoltcp default mirror leaves with its route.
            let tag: Option<[u8; 4]> = fields.get(1).map(|s| {
                let mut t = [b' '; 4];
                let m = s.len().min(4);
                t[..m].copy_from_slice(&s[..m]);
                t
            });
            {
                let node = LockNode::new();
                let mut g = ROUTES.lock(&node);
                g.routes.retain(|r| {
                    if r.rifc {
                        return true;
                    }
                    match tag {
                        None => false,
                        Some(t) => r.tag != t,
                    }
                });
            }
            let _ = sync_default_routes();
            Ok(n as u64)
        }
        b"tag" => {
            if fields.len() < 2 {
                return Err("bad arg in system call");
            }
            let mut tag = *b"    ";
            let src = &fields[1][..fields[1].len().min(4)];
            tag[..src.len()].copy_from_slice(src);
            let node = LockNode::new();
            ROUTES.lock(&node).tag = tag;
            Ok(n as u64)
        }
        b"prefer" => {
            let mut order = [0usize; MAX_ETHERS];
            let mut len = 0usize;
            for field in fields.iter().skip(1) {
                let index = parse_iface_name(field).ok_or("bad arg in system call")?;
                if !order[..len].contains(&index) {
                    if len >= MAX_ETHERS {
                        return Err("bad arg in system call");
                    }
                    order[len] = index;
                    len += 1;
                }
            }
            {
                let node = LockNode::new();
                let mut g = PREFER.lock(&node);
                g.order = order;
                g.len = len;
            }
            let _ = sync_default_routes();
            Ok(n as u64)
        }
        b"add" => {
            if fields.len() < 4 || fields.len() > 5 {
                return Err("bad arg in system call");
            }
            let target = parse_ip(fields[1]).ok_or("bad ip address syntax")?;
            let mask = parse_ipmask(fields[2]).ok_or("bad ip address syntax")?;
            let nexthop = parse_ip(fields[3]).ok_or("bad ip address syntax")?;
            let explicit = match fields.get(4) {
                Some(f) => Some(parse_iface_name(f).ok_or("bad arg in system call")?),
                None => None,
            };
            add_plain(target, mask, nexthop, explicit)?;
            Ok(n as u64)
        }
        b"remove" => {
            if fields.len() < 3 || fields.len() > 4 {
                return Err("bad arg in system call");
            }
            let target = parse_ip(fields[1]).ok_or("bad ip address syntax")?;
            let mask = parse_ipmask(fields[2]).ok_or("bad ip address syntax")?;
            let selector = match fields.get(3) {
                None => RemoveSelector::Any,
                Some(f) => {
                    if let Some(i) = parse_iface_name(f) {
                        RemoveSelector::Ifindex(i)
                    } else {
                        let nh = parse_ip(f).ok_or("bad ip address syntax")?;
                        RemoveSelector::Nexthop(nh)
                    }
                }
            };
            remove(target, mask, selector);
            Ok(n as u64)
        }
        b"route" => {
            if fields.len() < 2 {
                return Err("bad arg in system call");
            }
            let target = parse_ip(fields[1]).ok_or("bad ip address syntax")?;
            match lookup(&target) {
                Some(r) => {
                    crate::println!(
                        "devip: route {} {} {}",
                        alloc::string::String::from_utf8_lossy(&format_ip(&r.target)),
                        alloc::string::String::from_utf8_lossy(&format_mask(&r.mask)),
                        alloc::string::String::from_utf8_lossy(&format_ip(&r.nexthop))
                    );
                }
                None => crate::println!("devip: no route"),
            }
            Ok(n as u64)
        }
        _ => Err("bad arg in system call"),
    }
}

fn pad_right(s: &[u8], width: usize) -> Vec<u8> {
    // C's `%-<width>M`/`%-<width>I` semantics: PAD to the width, never
    // truncate — a longer value overflows the column (the donor's print;
    // e.g. the mask "255.255.255.255" at %-4M prints full).  The flags
    // (≤4) and tag (≤4 by construction) columns never overflow.
    let mut out = Vec::new();
    out.extend_from_slice(s);
    while out.len() < width {
        out.push(b' ');
    }
    out
}

fn pad_left(s: &[u8], width: usize) -> Vec<u8> {
    // C's `%3s`: right-justified.
    let mut out = Vec::new();
    while out.len() + s.len() < width {
        out.push(b' ');
    }
    out.extend_from_slice(s);
    out
}
