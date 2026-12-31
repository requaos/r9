//! Interface protocol (`ipifc.c`, contract §9). `bind ether <path>`
//! creates an `EtherDev`; adding a unicast IPv4 address updates the
//! Ethernet core and emits gratuitous ARP. `pkt` and `netdev` are unknown media.
//!
//! THE ADDRESS MODEL: the devip-visible tables (the self-table behind
//! /net/ipselftab, the route table behind /net/iproute) are devip-owned
//! and updated here at add/remove (the donor's addselfcache/v4addroute
//! shape, including the four v4 broadcast/network self-cache entries);
//! smoltcp learns only the real UNICAST address through
//! `update_ip_addrs` — the panic-boundary rule (P-F): a non-unicast
//! address (`0.0.0.0`/`::`) is ABSORBED devip-side as the
//! DHCP-in-progress marker (contract §12.6 — recorded on the lifc,
//! never passed through; smoltcp's update_ip_addrs panics on it), and
//! overflow past IFACE_MAX_ADDR_COUNT maps to a devip error string,
//! never a panic.
//!
//! BIND PERSISTENCE: the loopback AND ether mediums' `unbindonclose` are
//! 0 in the donor (their Medium structs leave it unset), so the binding
//! SURVIVES a ctl-fd close — `bind` and `add` can use
//! separate open/close cycles and must find the interface still bound.
//! `close_conv` honors exactly that flag discipline.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use smoltcp::wire::{IpCidr, Ipv4Cidr};

use crate::mcslock::{Lock, LockNode};
use crate::Result;

use super::conv::{self, Proto};
use super::medium;
use super::stack;
use super::{IP_NOADDR, SelKind, atoi, atol, format_ip, format_mask, is_v4, mask_ip, parse_ip, parse_ipmask, v4_of, v4prefix_of};

/// Address count limit used to reject overflow before updating smoltcp.
const IFACE_MAX_ADDR_COUNT: usize = 8;

/// A logical interface address (the donor's Iplifc): local/mask/remote
/// + the lifetimes (validlt/preflt; ~0 = forever).
pub(crate) struct Lifc {
    pub(crate) local: [u8; 16],
    pub(crate) mask: [u8; 16],
    pub(crate) remote: [u8; 16],
    pub(crate) validlt: u64,
    pub(crate) preflt: u64,
    /// `try` adds a tentative IPv6 address for DAD.
    pub(crate) tentative: bool,
    /// The absorbed non-unicast marker (contract §12.6): the address is
    /// recorded here and in the self-table but NEVER passed to smoltcp's
    /// update_ip_addrs (it panics on non-unicast).
    pub(crate) absorbed: bool,
    /// Recorded RFC 2461 §6.2.1 parameters from `add6`.
    pub(crate) onlink: bool,
    pub(crate) autoflag: bool,
    /// The address's origin timestamp (the donor's origint = NOW/1000 —
    /// recorded as 0 this era; no consumer reads it).
    #[allow(dead_code)]
    pub(crate) origint: u64,
    /// The self-cache addresses this lifc links (ipself's Iplink list:
    /// local, the v4 broadcast/network family, the v6 all-nodes and
    /// solicited-node multicasts, and addmulti groups), in add order.
    /// ipifclocal prints them (most recent first, the donor's prepend).
    pub(crate) links: Vec<[u8; 16]>,
}

/// One bound interface per medium, with its owning conversation,
/// logical addresses and router advertisement parameters.
pub(crate) struct Ifc {
    /// The binding ipifc conv id.
    conv: usize,
    medium: medium::MediumKind,
    /// The `#l` interface index for Ethernet interfaces; None for loopback.
    ifindex: Option<usize>,
    /// The bound device name (the donor's `ifc->dev`: medium name +
    /// conv id — `loopback0`; ether's is `ether0`/`ether1`/...).
    devname: Vec<u8>,
    maxtu: u32,
    lifcs: Vec<Lifc>,
    // The RA parameters (ipifcbind defaults, ipifc.c:143-153).
    // `recvra` and `sendra` record the `ra6` flags.
    recvra6: bool,
    sendra6: bool,
    mflag: bool,
    oflag: bool,
    maxraint: u32,
    minraint: u32,
    linkmtu: u32,
    reachtime: u32,
    rxmitra: u32,
    ttl: u32,
    routerlt: u32,
    // Packet counters (the status line's pktin/pktout/errin/errout).
    pktin: u64,
    pktout: u64,
    errin: u64,
    errout: u64,
}

/// The bound interfaces: one loopback slot and one slot per Ethernet
/// interface index.  A re-bind of a bound interface errors
/// "interface already bound"; different interfaces bind simultaneously.
struct Ifcs {
    loopback: Option<Ifc>,
    ethers: [Option<Ifc>; crate::netif::MAX_ETHERS],
}

impl Ifcs {
    fn for_conv(&self, id: usize) -> Option<&Ifc> {
        core::iter::once(&self.loopback)
            .chain(self.ethers.iter())
            .flatten()
            .find(|i| i.conv == id)
    }

    fn for_conv_mut(&mut self, id: usize) -> Option<&mut Ifc> {
        core::iter::once(&mut self.loopback)
            .chain(self.ethers.iter_mut())
            .flatten()
            .find(|i| i.conv == id)
    }

    fn any_ether(&self) -> bool {
        self.ethers.iter().any(|s| s.is_some())
    }
}

static IFC: Lock<Ifcs> = Lock::new(
    "devipifc",
    Ifcs { loopback: None, ethers: [const { None }; crate::netif::MAX_ETHERS] },
);

static PKTIN: [AtomicU64; crate::netif::MAX_ETHERS] =
    [const { AtomicU64::new(0) }; crate::netif::MAX_ETHERS];
static PKTOUT: [AtomicU64; crate::netif::MAX_ETHERS] =
    [const { AtomicU64::new(0) }; crate::netif::MAX_ETHERS];
static ERRIN: [AtomicU64; crate::netif::MAX_ETHERS] =
    [const { AtomicU64::new(0) }; crate::netif::MAX_ETHERS];
static ERROUT: [AtomicU64; crate::netif::MAX_ETHERS] =
    [const { AtomicU64::new(0) }; crate::netif::MAX_ETHERS];

pub(crate) fn note_pkt_in(ifindex: usize) {
    if let Some(c) = PKTIN.get(ifindex) {
        c.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn note_pkt_out(ifindex: usize) {
    if let Some(c) = PKTOUT.get(ifindex) {
        c.fetch_add(1, Ordering::Relaxed);
    }
}

pub(crate) fn note_pkt_err_out(ifindex: usize) {
    if let Some(c) = ERROUT.get(ifindex) {
        c.fetch_add(1, Ordering::Relaxed);
    }
}

fn reset_pkt_counts(ifindex: usize) {
    if ifindex < crate::netif::MAX_ETHERS {
        PKTIN[ifindex].store(0, Ordering::Relaxed);
        PKTOUT[ifindex].store(0, Ordering::Relaxed);
        ERRIN[ifindex].store(0, Ordering::Relaxed);
        ERROUT[ifindex].store(0, Ordering::Relaxed);
    }
}

fn ether_pkt_counts(ifindex: usize) -> (u64, u64, u64, u64) {
    if ifindex >= crate::netif::MAX_ETHERS {
        return (0, 0, 0, 0);
    }
    (
        PKTIN[ifindex].load(Ordering::Relaxed),
        PKTOUT[ifindex].load(Ordering::Relaxed),
        ERRIN[ifindex].load(Ordering::Relaxed),
        ERROUT[ifindex].load(Ordering::Relaxed),
    )
}

/// Is any ether ifc bound?  (arp.rs's route-mediated medium pick for the
/// 3-field `add` — the era's ether medium is the only one with ARP
/// machinery, and only when bound.)
pub(crate) fn ether_bound() -> bool {
    let node = LockNode::new();
    IFC.lock(&node).any_ether()
}

/// Is Ethernet interface `ifindex` bound?
pub(crate) fn ether_bound_if(ifindex: usize) -> bool {
    let node = LockNode::new();
    IFC.lock(&node).ethers.get(ifindex).is_some_and(|s| s.is_some())
}

fn new_ifc(
    conv: usize,
    kind: medium::MediumKind,
    ifindex: Option<usize>,
    devname: Vec<u8>,
) -> Ifc {
    Ifc {
        conv,
        medium: kind,
        ifindex,
        devname,
        maxtu: medium::maxtu(kind),
        lifcs: Vec::new(),
        recvra6: false,
        sendra6: false,
        mflag: false,
        oflag: false,
        maxraint: 600000,
        minraint: 200000,
        linkmtu: 0,
        reachtime: 0,
        rxmitra: 0,
        ttl: conv::MAX_TTL,
        routerlt: 3 * 600000,
        pktin: 0,
        pktout: 0,
        errin: 0,
        errout: 0,
    }
}

/// The host tests' Ethernet interface installation at index 0.
#[cfg(test)]
pub(crate) fn test_bind_ether(conv: usize) {
    test_bind_ether_if(conv, 0);
}

/// The host tests' indexed Ethernet interface installation: the record
/// mirrors bind()'s ether arm, paired with the pin's scripted ether core
/// (stack::install_test_ether_at).
#[cfg(test)]
pub(crate) fn test_bind_ether_if(conv: usize, ifindex: usize) {
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    let mut name = Vec::from(&b"ether"[..]);
    name.extend_from_slice(&super::proto::dec(ifindex as u64));
    guard.ethers[ifindex] = Some(new_ifc(
        conv,
        medium::MediumKind::Ether,
        Some(ifindex),
        name,
    ));
    reset_pkt_counts(ifindex);
    if let Some(ifc) = guard.ethers[ifindex].as_mut() {
        push_link_local_lifc(ifc, conv);
    }
}

/// The test ether-ifc teardown for interface 0.
#[cfg(test)]
pub(crate) fn test_unbind_ether() {
    test_unbind_ether_if(0);
}

/// The indexed test ether-ifc teardown (drops the record and its
/// lifcs' table entries).
#[cfg(test)]
pub(crate) fn test_unbind_ether_if(ifindex: usize) {
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    if let Some(ifc) = guard.ethers[ifindex].take() {
        for lifc in &ifc.lifcs {
            remove_address(lifc, ifc.ifindex);
        }
    }
}

/// Record the interface's EUI-64 link-local address as a lifc (the core
/// already carries it in its smoltcp address list).
fn push_link_local_lifc(ifc: &mut Ifc, conv_id: usize) {
    let Some(ifindex) = ifc.ifindex else { return };
    let sel = sel_of(ifc);
    let mac = {
        let node = LockNode::new();
        let g = stack::STACK.lock(&node);
        g.core_ref(sel).and_then(|core| core.dev.mac())
    };
    let Some(mac) = mac else { return };
    let local = stack::link_local_addr(mac);
    if ifc.lifcs.iter().any(|l| l.local == local) {
        return;
    }
    let mut mask = [0u8; 16];
    for b in &mut mask[..8] {
        *b = 0xff;
    }
    let mut lifc = Lifc {
        local,
        mask,
        remote: mask_ip(&local, &mask),
        validlt: u64::MAX,
        preflt: u64::MAX,
        tentative: false,
        absorbed: false,
        onlink: true,
        autoflag: true,
        origint: 0,
        links: Vec::new(),
    };
    if let Err(e) = add_address(conv_id, &mut lifc, Some(ifindex)) {
        super::netlog::emit(
            super::netlog::LOG_IP,
            alloc::format!("ipifc: link-local setup failed ({e})").into_bytes(),
        );
    }
    ifc.lifcs.push(lifc);
}

/// The ifc's seam-core selection (contract §12.4's per-ipifc
/// Interface): the ifc's add/remove update_ip_addrs ride it.
fn sel_of(ifc: &Ifc) -> stack::CoreSel {
    match ifc.ifindex {
        Some(i) => stack::CoreSel::Ether(i),
        None => stack::CoreSel::Loopback,
    }
}

/// Bind the conv to a medium (`bind <type> [path]` — ipifcbind,
/// ipifc.c:103-167).  The medium registry (medium.rs) resolves the name;
/// the seam core install is the medium's bind action.
pub(crate) fn bind(id: usize, args: &[&[u8]]) -> Result<()> {
    if args.is_empty() {
        return Err("bad arg in system call");
    }
    let kind = medium::find(args[0])?;
    let target = medium::resolve_bind(kind, args.get(1).copied())?;
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    match target {
        medium::BindTarget::Loopback => {
            if guard.loopback.is_some() {
                return Err("interface already bound");
            }
        }
        medium::BindTarget::Ether(ifindex) => {
            if guard.ethers[ifindex].is_some() {
                return Err("interface already bound");
            }
        }
    }
    // A free medium slot does not imply a free conversation: binding one
    // conversation to both media would make `for_conv` ambiguous.
    if guard.for_conv(id).is_some() {
        return Err("interface already bound");
    }
    // The binding conv must be open (the ctl write arrived on it).
    {
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        if t.table(Proto::Ipifc)[id].inuse == 0 {
            return Err("no free devices");
        }
    }
    let devname = medium::bind_medium(target, id)?;
    let (ifindex, ifc) = match target {
        medium::BindTarget::Loopback => (None, new_ifc(id, kind, None, devname)),
        medium::BindTarget::Ether(ifindex) => {
            (Some(ifindex), new_ifc(id, kind, Some(ifindex), devname))
        }
    };
    match ifindex {
        Some(i) => {
            reset_pkt_counts(i);
            guard.ethers[i] = Some(ifc);
            if let Some(ifc) = guard.ethers[i].as_mut() {
                push_link_local_lifc(ifc, id);
            }
        }
        None => guard.loopback = Some(ifc),
    }
    {
        let node = LockNode::new();
        conv::TABLES.lock(&node).table_mut(Proto::Ipifc)[id].bound = true;
    }
    // Replay default routes recorded before this core existed.
    super::route::replay_default_routes();
    if ifindex.is_some() {
        stack::ensure_poller();
    }
    Ok(())
}

/// Unbind (`unbind` — ipifcunbind, ipifc.c:173-216): drop every lifc
/// (with its self-table + route entries), drop the seam core, drop the
/// interface record.  The ether slot's drop closes the adapter's netif
/// conversations (EtherDev's Drop) so a re-bind re-allocates cleanly.
///
/// Conversations of every protocol may hold sockets/pools
/// in the dying core's SocketSet (a conv's lifetime is its open fds —
/// nothing ties it to the binding conv).  Dropping the core under them
/// leaves stale handles: after a later RE-bind the fresh SocketSet
/// reuses slot indices from zero, and the orphaned conv's next op would
/// panic smoltcp's handle check or, worse, silently alias a different
/// live conversation's socket.  So BEFORE the core drops, every conv
/// whose `sel` names it is orphaned: sock/pool references cleared (the
/// sockets themselves die with the core's drop), the hangup marker set
/// (the read/write paths error "i/o on hungup channel" / the udp
/// sibling), and blocked waiters woken — the closeconv wake shape.
pub(crate) fn unbind(id: usize) -> Result<()> {
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    // Which slot owns this conv?
    let ifindex = if guard.loopback.as_ref().is_some_and(|i| i.conv == id) {
        None
    } else if let Some((idx, _)) = guard
        .ethers
        .iter()
        .enumerate()
        .find(|(_, slot)| slot.as_ref().is_some_and(|i| i.conv == id))
    {
        Some(idx)
    } else {
        return Err("ipifc not yet bound to device");
    };
    let ifc = match ifindex {
        Some(i) => guard.ethers[i].take(),
        None => guard.loopback.take(),
    };
    let Some(ifc) = ifc else {
        return Err("ipifc not yet bound to device");
    };
    for lifc in &ifc.lifcs {
        remove_address(lifc, ifc.ifindex);
    }
    drop(guard);
    // The orphan sweep: TABLES → STACK is the documented nesting, but the
    // sweep needs only TABLES (it clears CONV-side references; the sockets
    // die with the core drop below).  The wake runs after every guard drops.
    let sel = match ifindex {
        Some(i) => stack::CoreSel::Ether(i),
        None => stack::CoreSel::Loopback,
    };
    let mut pids: Vec<u64> = Vec::new();
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        // ipifcinuse goes false: the slot is free once no file holds it.
        t.table_mut(Proto::Ipifc)[id].bound = false;
        for p in Proto::ALL {
            for c in t.table_mut(p).iter_mut() {
                if !c.touches_sel(sel) || !c.has_socket_state() {
                    continue;
                }
                let primary_sel = c.sel;
                if let Some(h) = c.sock.take()
                    && primary_sel != sel
                {
                    let node = LockNode::new();
                    let mut g = stack::STACK.lock(&node);
                    if let Some(core) = g.core_mut(primary_sel) {
                        core.sockets.remove(h);
                    }
                }
                let extras = core::mem::take(&mut c.extra_socks);
                for (esel, h) in extras {
                    if esel != sel {
                        let node = LockNode::new();
                        let mut g = stack::STACK.lock(&node);
                        if let Some(core) = g.core_mut(esel) {
                            core.sockets.remove(h);
                        }
                    }
                }
                let pools = core::mem::take(&mut c.pools);
                for pool in pools {
                    if pool.sel() != sel {
                        pool.teardown();
                    }
                }
                let msg: Vec<u8> = b"devip: medium unbound".to_vec();
                if c.hangup.is_none() {
                    c.hangup = Some(msg.clone());
                }
                c.errq.push_back(msg);
                c.waiters.drain_into(&mut pids);
            }
        }
    }
    if let Some(i) = ifindex {
        super::route::remove_interface_ifindex(i);
        super::arp::flush_if(i);
        if !ether_bound() {
            stack::stop_poller();
        }
    }
    // The seam core goes away — TAKEN out of the cell and dropped only
    // after the guard drops: ether's Drop closes the adapter's netif
    // convs, and netif's close path takes NETIF/INGRESS — the seam
    // never holds STACK across them (the bind path's "adapter
    // construction OUTSIDE the stack cell" discipline, mirrored to the
    // teardown).
    let taken = {
        let node = LockNode::new();
        let mut g = stack::STACK.lock(&node);
        match ifindex {
            Some(i) => g.ethers[i].take(),
            None => g.core.take(),
        }
    };
    drop(taken);
    // Interface removal changes which bound core owns an interface-less
    // default mirror.
    super::route::replay_default_routes();
    // The orphaned convs' blocked readers/writers wake to the hangup
    // error — AFTER every guard drops (the wake-after-drop discipline).
    if !pids.is_empty()
        && let Ok(h) = stack::hooks()
    {
        (h.wake)(&pids);
    }
    Ok(())
}

/// The proto close hook (conv.rs's closeconv calls here): unbind ONLY
/// when the medium's unbindonclose flag is set — loopback's AND ether's
/// are 0 (the donors' Medium structs leave it unset), so the binding
/// PERSISTS across ctl close (the bind → close → add flow
/// depends on it — ipconfig's open/close-per-write shape).
pub(crate) fn close_conv(_t: &mut conv::ConvTables, _id: usize) {
    // unbindonclose == 0 for both mediums → no action (the donor's
    // ipifcclose checks the flag and does nothing).
}

/// `add <local> [mask]` (ipifcadd, ipifc.c:368-530): validate BEFORE
/// smoltcp (P-F), then the lifc + self-table + route + smoltcp updates.
/// Defaults: class mask for mask, `local AND mask` for remote.
/// A duplicate add of the same address is a no-op (the donor's
/// already-a-local-address arm, ipifc.c:423-437). The IPv4 Ethernet path
/// ends with the donor's areg=sendgarp: a gratuitous ARP announcing the
/// new address (smoltcp never sends one — phyadapt's EtherDev emits it).
pub(crate) fn add(id: usize, args: &[&[u8]], tentative: bool) -> Result<()> {
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    let Some(ifc) = guard.for_conv_mut(id) else {
        return Err("ipifc not yet bound to device");
    };
    let ip = parse_ip(args.first().ok_or("bad arg in system call")?).ok_or("bad ip address syntax")?;
    let mask = match args.len() {
        1 => defmask(&ip),
        _ => parse_ipmask(args[1]).ok_or("bad ip address syntax")?,
    };
    // [remote [mtu [proxy]]] — parse remote when present; the mtu arm
    // honors the medium's bounds (ipifc.c:391-395), proxy is a
    // recorded no-op flag this era.
    if args.len() >= 3 {
        let _remote = parse_ip(args[2]).ok_or("bad ip address syntax")?;
    }
    if args.len() >= 4 {
        let mtu = atoi(args[3]);
        if mtu >= medium::mintu(ifc.medium) && mtu <= medium::maxtu(ifc.medium) {
            ifc.maxtu = mtu;
        }
    }
    let remote = mask_ip(&ip, &mask);
    // The duplicate arm (the donor's already-a-local no-op, ipifc.c:423-437,
    // extended for the DAD tail): a tentative→confirmed transition (the
    // `try` recorded the v6 address devip-side ONLY; the confirming `add`
    // after a quiet DAD window pushes it to smoltcp NOW — the address was
    // never usable while tentative).
    if let Some(pos) = ifc.lifcs.iter().position(|l| l.local == ip) {
        let was = ifc.lifcs[pos].tentative;
        let absorbed = ifc.lifcs[pos].absorbed;
        let m = ifc.lifcs[pos].mask;
        ifc.lifcs[pos].tentative = tentative && !is_v4(&ip);
        if was && !tentative && !absorbed && !is_v4(&ip) {
            let sel = sel_of(ifc);
            // The P-F cap at the confirm push (the try consumed no slot).
            let pushed = ifc.lifcs.iter().filter(|l| !l.absorbed && !l.tentative).count();
            if pushed >= IFACE_MAX_ADDR_COUNT {
                return Err("devip: too many addresses");
            }
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                let v6 = smoltcp::wire::Ipv6Address::from(ip);
                core.iface.update_ip_addrs(|addrs| {
                    let _ = addrs.push(IpCidr::Ipv6(smoltcp::wire::Ipv6Cidr::new(v6, mask_prefix(&m))));
                });
            }
        }
        return Ok(());
    }
    // P-F: the non-unicast absorption (0.0.0.0 / :: — the DHCP-in-progress
    // marker — v6 multicast, v4 MULTICAST (224/4), and the v4 limited
    // broadcast 255.255.255.255; smoltcp's update_ip_addrs panics on any
    // address that is neither unicast nor unspecified — check_ip_addrs
    // fails 224/4's non-unicast and 255.255.255.255's is_broadcast) —
    // record the lifc, update the devip-visible tables, NEVER call
    // smoltcp's update_ip_addrs with it.
    let unspecified = ip == IP_NOADDR || (is_v4(&ip) && v4_of(&ip) == Some([0, 0, 0, 0]));
    let mcast6 = !is_v4(&ip) && ip[0] == 0xff;
    let mcast4 = is_v4(&ip) && v4_of(&ip).is_some_and(|v| (v[0] & 0xf0) == 0xe0);
    let bcast4 = v4_of(&ip) == Some([255, 255, 255, 255]);
    let absorb = unspecified || mcast6 || mcast4 || bcast4;
    if absorb {
        // Log the absorption: it is deliberate but
        // invisible on the wire — it shows up in netlog under `ip`.
        let what = if unspecified {
            "the unspecified address (the DHCP-in-progress marker)"
        } else if mcast6 {
            "a v6 multicast address"
        } else {
            "a v4 multicast/broadcast address"
        };
        super::netlog::emit(
            super::netlog::LOG_IP,
            alloc::format!("ipifc: absorbed add of {what}").into_bytes(),
        );
        super::netlog::netlog_dbg!(super::netlog::LOG_IP, "devip: absorbed non-unicast add");
    }
    // The cap check BEFORE any mutation: overflow maps to a devip
    // error — never an smoltcp panic (P-F).  The count is of PUSHED
    // addresses (absorbed markers and tentative (DAD-pending) v6 lifcs
    // consume no smoltcp slot).
    if !absorb && ifc.lifcs.iter().filter(|l| !l.absorbed && !l.tentative).count() >= IFACE_MAX_ADDR_COUNT {
        return Err("devip: too many addresses");
    }
    let sel = sel_of(ifc);
    let mut lifc = Lifc {
        local: ip,
        mask,
        remote,
        validlt: u64::MAX,
        preflt: u64::MAX,
        tentative: tentative && !is_v4(&ip),
        absorbed: absorb,
        onlink: true,
        autoflag: true,
        origint: 0,
        links: Vec::new(),
    };
    if !lifc.absorbed && !lifc.tentative {
        // smoltcp learns the unicast, DAD-confirmed address — on the
        // ifc's own core for either address family.
        let node = LockNode::new();
        let mut g = stack::STACK.lock(&node);
        let core = g.core_mut(sel).ok_or("devip: no bound medium")?;
        if is_v4(&ip) {
            let v4 = v4_of(&ip).unwrap();
            let pfx = mask_prefix_v4(&mask);
            let cidr = Ipv4Cidr::new(v4.into(), pfx);
            core.iface.update_ip_addrs(|addrs| {
                let _ = addrs.push(IpCidr::Ipv4(cidr));
            });
        } else {
            let v6 = smoltcp::wire::Ipv6Address::from(ip);
            let cidr = smoltcp::wire::Ipv6Cidr::new(v6, mask_prefix(&mask));
            core.iface.update_ip_addrs(|addrs| {
                let _ = addrs.push(IpCidr::Ipv6(cidr));
            });
        }
    }
    // The devip-visible tables (the donor's addselfcache/v4addroute
    // tails), then the lifc joins the interface record.
    let pushed = !lifc.absorbed && !lifc.tentative;
    if pushed && !is_v4(&ip)
        && let Some(i) = ifc.ifindex
        && let Some(mac) = crate::netif::multicast_mac(&solicited_node(&ip))
    {
        crate::netif::add_multicast_if(i, mac);
    }
    add_address(id, &mut lifc, ifc.ifindex)?;
    ifc.lifcs.push(lifc);
    // The donor's areg=sendgarp (contract §10): a gratuitous ARP on
    // every new ether address (the who-has-own-address request, emitted
    // devip-side — smoltcp does not send one on update_ip_addrs).
    // AFTER the smoltcp update (the address is live when announced);
    // after the guard-chain drops is not needed (IFC → STACK is the
    // documented nesting — but the garp's tx_post is a driver op, no
    // port lock; STACK is held here for the dev access).  A tentative
    // (DAD-pending) or absorbed address was never pushed — no garp.
    if pushed
        && sel.ifindex().is_some()
        && let Some(v4) = v4_of(&ip)
    {
        let node = LockNode::new();
        let mut g = stack::STACK.lock(&node);
        if let Some(core) = g.core_mut(sel) {
            core.dev.send_gratuitous_arp(v4);
        }
    }
    Ok(())
}

/// Abort every TCP conversation still bound to the removed local address:
/// the socket is dropped from the core and every waiter wakes with
/// "devip: local address removed".  Conversations on surviving addresses
/// (and the loopback core) are untouched.
fn abort_local(sel: stack::CoreSel, local: &[u8; 16]) {
    let mut pids: Vec<u64> = Vec::new();
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let mut removed: Vec<smoltcp::iface::SocketHandle> = Vec::new();
        let mut pools: Vec<stack::AcceptPool> = Vec::new();
        let mut estab_dec = 0usize;
        for c in t.table_mut(Proto::Tcp).iter_mut() {
            if c.sel != sel || c.laddr != *local {
                continue;
            }
            if let Some(handle) = c.sock.take() {
                removed.push(handle);
            }
            for (_, handle) in core::mem::take(&mut c.extra_socks) {
                removed.push(handle);
            }
            pools.extend(core::mem::take(&mut c.pools));
            if c.estab {
                c.estab = false;
                estab_dec += 1;
            }
            let msg: Vec<u8> = b"devip: local address removed".to_vec();
            if c.hangup.is_none() {
                c.hangup = Some(msg.clone());
            }
            c.errq.push_back(msg);
            c.waiters.drain_into(&mut pids);
        }
        for _ in 0..estab_dec {
            super::proto::tcp_curr_estab_dec();
        }
        for pool in pools {
            pool.teardown();
        }
        if !removed.is_empty() {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                for handle in removed {
                    core.sockets.remove(handle);
                }
            }
        }
    }
    if !pids.is_empty() {
        if let Ok(h) = stack::hooks() {
            (h.wake)(&pids);
        } else {
            let _ = crate::kproc::wake(&pids);
        }
    }
}

/// `remove <local> <mask>` (ipifcrem): drop the lifc and its table
/// entries; not-found → the donor's "lifc not found" arm maps to a
/// plain error.
pub(crate) fn remove(id: usize, args: &[&[u8]]) -> Result<()> {
    let (sel, abort, removed_local) = {
        let node = LockNode::new();
        let mut guard = IFC.lock(&node);
        let Some(ifc) = guard.for_conv_mut(id) else {
            return Err("ipifc not yet bound to device");
        };
        if args.len() != 2 {
            return Err("bad arg in system call");
        }
        let ip = parse_ip(args[0]).ok_or("bad ip address syntax")?;
        let mask = parse_ipmask(args[1]).ok_or("bad ip address syntax")?;
        let Some(pos) = ifc.lifcs.iter().position(|l| l.local == ip && l.mask == mask) else {
            return Err("devip: no such local address");
        };
        let lifc = ifc.lifcs.remove(pos);
        let sel = sel_of(ifc);
        let removed_local = lifc.local;
        remove_address(&lifc, ifc.ifindex);
        let remaining_v4 = ifc
            .lifcs
            .iter()
            .find(|l| !l.absorbed && !l.tentative && is_v4(&l.local))
            .and_then(|l| v4_of(&l.local));
        // smoltcp's address list drops the address too (only when it was
        // PUSHED — an absorbed or tentative lifc never reached smoltcp) —
        // on the ifc's own core for either address family.
        if !lifc.absorbed && !lifc.tentative {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                if is_v4(&lifc.local) {
                    let v4 = v4_of(&lifc.local).unwrap();
                    core.iface.update_ip_addrs(|addrs| {
                        if let Some(i) = addrs.iter().position(|a| {
                            matches!(a, IpCidr::Ipv4(c) if c.address().octets() == v4)
                        }) {
                            addrs.remove(i);
                        }
                    });
                } else {
                    core.iface.update_ip_addrs(|addrs| {
                        if let Some(i) = addrs.iter().position(|a| {
                            matches!(a, IpCidr::Ipv6(c) if c.address().octets() == lifc.local)
                        }) {
                            addrs.remove(i);
                        }
                    });
                }
                // update_ip_addrs flushes smoltcp's neighbor cache; re-seed
                // surviving peers before releasing STACK so the remaining
                // endpoints keep talking without an ARP blackout.
                if let (Some(ifindex), Some(local_v4), Some(mac)) =
                    (ifc.ifindex, remaining_v4, core.dev.mac())
                {
                    let removed_v4 = v4_of(&removed_local);
                    let mut restored = 0usize;
                    for (peer_ip, peer_mac) in super::arp::resolved_v4_if(ifindex) {
                        if peer_ip == local_v4
                            || Some(peer_ip) == removed_v4
                            || peer_mac == mac
                        {
                            continue;
                        }
                        restore_arp_neighbor(ifindex, mac, local_v4, peer_ip, peer_mac);
                        restored += 1;
                    }
                    if restored > 0 {
                        let now = stack::instant_now();
                        for _ in 0..stack::RX_DRIVE_CAP {
                            match core.iface.poll_ingress_single(
                                now,
                                &mut core.dev,
                                &mut core.sockets,
                            ) {
                                smoltcp::iface::PollIngressSingleResult::None => break,
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        (
            sel,
            !lifc.absorbed && !lifc.tentative && sel.ifindex().is_some(),
            removed_local,
        )
    };
    if abort {
        abort_local(sel, &removed_local);
    }
    Ok(())
}

fn restore_arp_neighbor(
    ifindex: usize,
    local_mac: [u8; 6],
    local_ip: [u8; 4],
    peer_ip: [u8; 4],
    peer_mac: [u8; 6],
) {
    use smoltcp::wire::{
        ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
        EthernetRepr, Ipv4Address,
    };
    let repr = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: EthernetAddress(peer_mac),
        source_protocol_addr: Ipv4Address::from(peer_ip),
        target_hardware_addr: EthernetAddress(local_mac),
        target_protocol_addr: Ipv4Address::from(local_ip),
    };
    let mut frame = [0u8; 14 + 28];
    let mut ef = EthernetFrame::new_unchecked(&mut frame[..]);
    EthernetRepr {
        src_addr: EthernetAddress(peer_mac),
        dst_addr: EthernetAddress(local_mac),
        ethertype: EthernetProtocol::Arp,
    }
    .emit(&mut ef);
    let mut pkt = ArpPacket::new_unchecked(ef.payload_mut());
    repr.emit(&mut pkt);
    crate::netif::rx_ingress_if(ifindex, &frame);
}

/// The ipifc ctl dispatch (ipifcctl, ipifc.c:758-795): unknown verb →
/// "unsupported ctl".
pub(crate) fn ctl(id: usize, verb: &[u8], args: &[&[u8]]) -> Result<()> {
    match verb {
        b"bind" => bind(id, args),
        b"add" => add(id, args, false),
        b"try" => add(id, args, true),
        b"add6" => add6(id, args),
        b"ra6" => ra6(id, args),
        b"remove" => remove(id, args),
        b"unbind" => unbind(id),
        b"mtu" => {
            let node = LockNode::new();
            let mut guard = IFC.lock(&node);
            let Some(ifc) = guard.for_conv_mut(id) else {
                return Err("ipifc not yet bound to device");
            };
            if args.is_empty() {
                return Err("bad arg in system call");
            }
            let mtu = atoi(args[0]);
            if mtu < medium::mintu(ifc.medium) || mtu > medium::maxtu(ifc.medium) {
                return Err("bad arg in system call");
            }
            ifc.maxtu = mtu;
            Ok(())
        }
        b"reassemble" => Ok(()), // recorded no-op this era (no forwarding)
        b"iprouting" => Ok(()),  // forwarding toggle — no routing this era
        _ => Err("unsupported ctl"),
    }
}

/// `add6 <v6addr> <pfx-len> [onlink auto validlt preflt]` (ipifcadd6,
/// ipifc.c:1611-1673): the PREFIX + the ifc's MAC derive the EUI-64
/// address (ethermedium's pref2addr — pref[8]=ea[0]|0x2, 0xFFFE infix),
/// then the plain `add` path with the `/<plen>` mask; the lifc records
/// the RFC 2461 §6.2.1 parameters.  Donor errors verbatim: "bad arg in
/// system call" (Ebadarg — field count), "bad ipv6 address" (the prefix
/// didn't parse as v6), "valid ipv6 lifetime less than preferred
/// lifetime", "negative ipv6 prefix length", "ipv6 prefix is link-local",
/// "no pref2addr on interface" (a MAC-less medium).
fn add6(id: usize, args: &[&[u8]]) -> Result<()> {
    if args.is_empty() || args.len() > 6 {
        return Err("bad arg in system call");
    }
    let prefix = parse_ip(args[0]).ok_or("bad ipv6 address")?;
    // The donor's parseip(...) != 6 arm: a v4-mapped parse is not a v6
    // prefix.
    if is_v4(&prefix) {
        return Err("bad ipv6 address");
    }
    // plen defaults 64 (the donor's `int plen = 64`); atoi's base-0 form
    // keeps the sign so the donor's negative-prefix arm fires.
    let plen: i64 = if args.len() >= 2 { atol(args[1]) } else { 64 };
    let onlink = if args.len() >= 3 { atoi(args[2]) != 0 } else { true };
    let autoflag = if args.len() >= 4 { atoi(args[3]) != 0 } else { true };
    let validlt = if args.len() >= 5 { atol(args[4]) as u64 } else { u64::MAX };
    let preflt = if args.len() >= 6 { atol(args[5]) as u64 } else { u64::MAX };
    if validlt < preflt {
        return Err("valid ipv6 lifetime less than preferred lifetime");
    }
    if plen < 0 {
        return Err("negative ipv6 prefix length");
    }
    // islinklocal: fe80::/10 (the top 10 bits 0x3f8).
    if prefix[0] == 0xfe && (prefix[1] & 0xc0) == 0x80 {
        return Err("ipv6 prefix is link-local");
    }
    // pref2addr needs the ifc's MAC (ethermedium's pref2addr — the
    // loopback medium has none).
    let mac = {
        let node = LockNode::new();
        let guard = IFC.lock(&node);
        let Some(ifc) = guard.for_conv(id) else {
            return Err("ipifc not yet bound to device");
        };
        let sel = sel_of(ifc);
        let node = LockNode::new();
        let g = stack::STACK.lock(&node);
        g.core_ref(sel).and_then(|core| core.dev.mac())
    };
    let Some(mac) = mac else {
        return Err("no pref2addr on interface");
    };
    // etherpref2addr (ethermedium.c:757-767): prefix | EUI-64(mac).
    let mut addr = prefix;
    addr[8] = mac[0] | 0x2;
    addr[9] = mac[1];
    addr[10] = mac[2];
    addr[11] = 0xff;
    addr[12] = 0xfe;
    addr[13] = mac[3];
    addr[14] = mac[4];
    addr[15] = mac[5];
    // The donor re-enters ipifcadd with `add <addr> /<plen>`; replicate
    // with the parameter block recorded on the lifc.
    let mut mask = [0u8; 16];
    let plen = plen.min(128) as usize;
    for i in 0..plen {
        mask[i / 8] |= 0x80 >> (i % 8);
    }
    add6_record(id, addr, mask, onlink, autoflag, validlt, preflt)
}

/// The add6 tail: the plain `add` path with the RFC parameters carried
/// (the donor's lifcp handoff — ipifc.c:446-451).
fn add6_record(
    id: usize,
    addr: [u8; 16],
    mask: [u8; 16],
    onlink: bool,
    autoflag: bool,
    validlt: u64,
    preflt: u64,
) -> Result<()> {
    // The duplicate arm (ipifc.c:428-434): a re-add6 of an existing
    // address refreshes the parameter block (never tentative).
    {
        let node = LockNode::new();
        let mut guard = IFC.lock(&node);
        let Some(ifc) = guard.for_conv_mut(id) else {
            return Err("ipifc not yet bound to device");
        };
        if let Some(l) = ifc.lifcs.iter_mut().find(|l| l.local == addr) {
            l.onlink = onlink;
            l.autoflag = autoflag;
            l.validlt = validlt;
            l.preflt = preflt;
            let was = l.tentative;
            l.tentative = false;
            let absorbed = l.absorbed;
            let sel = sel_of(ifc);
            if was && !absorbed {
                let pushed = ifc.lifcs.iter().filter(|l| !l.absorbed && !l.tentative).count();
                if pushed >= IFACE_MAX_ADDR_COUNT {
                    return Err("devip: too many addresses");
                }
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                if let Some(core) = g.core_mut(sel) {
                    core.iface.update_ip_addrs(|addrs| {
                        let _ = addrs.push(IpCidr::Ipv6(smoltcp::wire::Ipv6Cidr::new(
                            smoltcp::wire::Ipv6Address::from(addr),
                            mask_prefix(&mask),
                        )));
                    });
                }
            }
            return Ok(());
        }
    }
    // The fresh lifc: add()'s shape with the parameter block (never
    // tentative — add6 is the RA/autoconf path's confirmed form).
    {
        let node = LockNode::new();
        let mut guard = IFC.lock(&node);
        let Some(ifc) = guard.for_conv_mut(id) else {
            return Err("ipifc not yet bound to device");
        };
        let absorb = addr[0] == 0xff; // the P-F multicast guard
        if !absorb && ifc.lifcs.iter().filter(|l| !l.absorbed && !l.tentative).count() >= IFACE_MAX_ADDR_COUNT {
            return Err("devip: too many addresses");
        }
        let sel = sel_of(ifc);
        let mut lifc = Lifc {
            local: addr,
            mask,
            remote: mask_ip(&addr, &mask),
            validlt,
            preflt,
            tentative: false,
            absorbed: absorb,
            onlink,
            autoflag,
            origint: 0,
            links: Vec::new(),
        };
        if !lifc.absorbed {
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            let core = g.core_mut(sel).ok_or("devip: no bound medium")?;
            core.iface.update_ip_addrs(|addrs| {
                let _ = addrs.push(IpCidr::Ipv6(smoltcp::wire::Ipv6Cidr::new(
                    smoltcp::wire::Ipv6Address::from(addr),
                    mask_prefix(&mask),
                )));
            });
        }
        if !lifc.absorbed
            && let Some(i) = ifc.ifindex
            && let Some(mac) = crate::netif::multicast_mac(&solicited_node(&addr))
        {
            crate::netif::add_multicast_if(i, mac);
        }
        add_address(id, &mut lifc, ifc.ifindex)?;
        ifc.lifcs.push(lifc);
    }
    Ok(())
}

/// `ra6 <keyword> <value> ...` (ipifcra6, ipifc.c:705-752): the RA
/// parameter block — keywords recvra sendra mflag oflag maxraint
/// minraint linkmtu reachtime rxmitra ttl routerlt (the contract §9.1
/// list).  Ebadarg on an odd field count / unknown keyword; the
/// maxraint<minraint consistency check RESTORES the old values before
/// erroring. These parameters are reflected in interface status;
/// `recvra` does not toggle smoltcp SLAAC. `StackCore::new_ether`
/// enables it independently on the live Ethernet interface.
fn ra6(id: usize, args: &[&[u8]]) -> Result<()> {
    if args.len() % 2 != 0 {
        return Err("bad arg in system call");
    }
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    let Some(ifc) = guard.for_conv_mut(id) else {
        return Err("ipifc not yet bound to device");
    };
    let vmax = ifc.maxraint;
    let vmin = ifc.minraint;
    let mut i = 0;
    while i + 1 < args.len() {
        let kw = args[i];
        let val = args[i + 1];
        match kw {
            b"recvra" => ifc.recvra6 = atoi(val) != 0,
            b"sendra" => ifc.sendra6 = atoi(val) != 0,
            b"mflag" => ifc.mflag = atoi(val) != 0,
            b"oflag" => ifc.oflag = atoi(val) != 0,
            b"maxraint" => ifc.maxraint = atoi(val),
            b"minraint" => ifc.minraint = atoi(val),
            b"linkmtu" => ifc.linkmtu = atoi(val),
            b"reachtime" => ifc.reachtime = atoi(val),
            b"rxmitra" => ifc.rxmitra = atoi(val),
            b"ttl" => ifc.ttl = atoi(val),
            b"routerlt" => ifc.routerlt = atoi(val),
            _ => return Err("bad arg in system call"),
        }
        i += 2;
    }
    if ifc.maxraint < ifc.minraint {
        ifc.maxraint = vmax;
        ifc.minraint = vmin;
        return Err("bad arg in system call");
    }
    Ok(())
}

fn is_v6_link_local(a: &[u8; 16]) -> bool {
    a[0] == 0xfe && (a[1] & 0xc0) == 0x80
}

/// Choose a source address on one ifc for `raddr`: same-family lifcs,
/// preferring the same subnet/on-link, then the first non-tentative,
/// non-absorbed address (non-link-local v6 before link-local fallback).
fn find_local_ip_on(ifc: &Ifc, raddr: &[u8; 16]) -> [u8; 16] {
    let mut first: Option<[u8; 16]> = None;
    let mut first_ll: Option<[u8; 16]> = None;
    for l in &ifc.lifcs {
        if l.absorbed || l.tentative || l.local == IP_NOADDR {
            continue;
        }
        if is_v4(&l.local) != is_v4(raddr) {
            continue;
        }
        if mask_ip(raddr, &l.mask) == mask_ip(&l.local, &l.mask) {
            return l.local;
        }
        if !is_v4(&l.local) && is_v6_link_local(&l.local) {
            if is_v6_link_local(raddr) && first_ll.is_none() {
                first_ll = Some(l.local);
            }
        } else if first.is_none() {
            first = Some(l.local);
        }
    }
    first.or(first_ll).unwrap_or(IP_NOADDR)
}

/// Usable local unicast source addresses on the interface selected for
/// `raddr`, primary first.  Multipath route indices pick successive entries so
/// independent routes can leave from distinct local addresses.
pub(crate) fn local_sources_for(raddr: &[u8; 16]) -> Vec<[u8; 16]> {
    let primary = find_local_ip(raddr);
    let node = LockNode::new();
    let guard = IFC.lock(&node);
    let mut same = Vec::new();
    let mut other = Vec::new();
    let mut link_local = Vec::new();
    let mut found = false;
    for ifc in core::iter::once(&guard.loopback).chain(guard.ethers.iter()).flatten() {
        if !ifc.lifcs.iter().any(|l| !l.absorbed && !l.tentative && l.local == primary) {
            continue;
        }
        found = true;
        for l in &ifc.lifcs {
            if l.absorbed || l.tentative || l.local == IP_NOADDR {
                continue;
            }
            if is_v4(&l.local) != is_v4(raddr) {
                continue;
            }
            if l.local == primary {
                continue;
            }
            if mask_ip(raddr, &l.mask) == mask_ip(&l.local, &l.mask) {
                same.push(l.local);
            } else if !is_v4(&l.local) && is_v6_link_local(&l.local) {
                link_local.push(l.local);
            } else {
                other.push(l.local);
            }
        }
        break;
    }
    let mut out = Vec::new();
    if found && primary != IP_NOADDR {
        out.push(primary);
    }
    for addr in same.into_iter().chain(other).chain(link_local) {
        if !out.contains(&addr) {
            out.push(addr);
        }
    }
    out
}

pub(crate) fn local_source_for_route(raddr: &[u8; 16], route_id: usize) -> [u8; 16] {
    let sources = local_sources_for(raddr);
    sources.get(route_id).copied().or_else(|| sources.first().copied()).unwrap_or(IP_NOADDR)
}

/// The core owning an explicitly configured local address, if any.
pub(crate) fn core_for_local(local: &[u8; 16]) -> Option<stack::CoreSel> {
    let node = LockNode::new();
    let guard = IFC.lock(&node);
    for ifc in core::iter::once(&guard.loopback).chain(guard.ethers.iter()).flatten() {
        if ifc
            .lifcs
            .iter()
            .any(|l| !l.absorbed && !l.tentative && &l.local == local)
        {
            return Some(sel_of(ifc));
        }
    }
    None
}

/// findlocalip (devip.c:723-726): the local address closest to the
/// remote.  127/8 and ::1 select the loopback iface's same-family
/// address.  Other destinations follow the route-selected interface,
/// then the preferred bound interface, selecting a same-subnet lifc
/// first and otherwise the first usable same-family lifc.
pub(crate) fn find_local_ip(raddr: &[u8; 16]) -> [u8; 16] {
    let node = LockNode::new();
    let guard = IFC.lock(&node);
    let loopback = stack::is_loopback_class(raddr);
    if loopback {
        if let Some(ifc) = guard.loopback.as_ref() {
            for l in &ifc.lifcs {
                if l.absorbed || l.tentative {
                    continue;
                }
                if stack::is_loopback_class(&l.local) && is_v4(&l.local) == is_v4(raddr) {
                    return l.local;
                }
            }
        }
        return IP_NOADDR;
    }
    if let Some(r) = super::route::lookup(raddr) {
        if let Some(i) = r.ifindex {
            if let Some(ifc) = guard.ethers.get(i).and_then(|s| s.as_ref()) {
                return find_local_ip_on(ifc, raddr);
            }
        } else if r.ifc_id.is_some() {
            if let Some(ifc) = guard.loopback.as_ref() {
                return find_local_ip_on(ifc, raddr);
            }
        }
    }
    let mut best: Option<(usize, (u32, u8, usize))> = None;
    for (i, slot) in guard.ethers.iter().enumerate() {
        let ifc = match slot {
            Some(ifc) => ifc,
            None => continue,
        };
        let rank = super::route::iface_priority(i);
        if best.map_or(true, |(_, r)| rank < r) {
            best = Some((i, rank));
        }
        let _ = ifc;
    }
    if let Some((i, _)) = best
        && let Some(ifc) = guard.ethers[i].as_ref()
    {
        let a = find_local_ip_on(ifc, raddr);
        if a != IP_NOADDR {
            return a;
        }
    }
    for ifc in core::iter::once(&guard.loopback).chain(guard.ethers.iter()).flatten() {
        let a = find_local_ip_on(ifc, raddr);
        if a != IP_NOADDR {
            return a;
        }
    }
    IP_NOADDR
}

/// Select a source address on one explicitly scoped Ethernet interface.
pub(crate) fn find_local_ip_if(index: usize, raddr: &[u8; 16]) -> [u8; 16] {
    let node = LockNode::new();
    let guard = IFC.lock(&node);
    guard.ethers.get(index).and_then(|slot| slot.as_ref()).map_or(IP_NOADDR, |ifc| {
        find_local_ip_on(ifc, raddr)
    })
}

/// ipforme (ipifc.c:1083-1098): is the address one of ours (the
/// self-table), Runi-typed?  Used by setladdrport's "not a local IP
/// address" check.
pub(crate) fn ip_for_me(addr: &[u8; 16]) -> bool {
    super::selftab_contains(addr) || super::selftab_acceptall()
}

/// The ipifc status read (ipifcstate, ipifc.c:218-249): the device
/// line, then one per-address line.  **[man-vs-src]**: the source
/// format is the contract.
pub(crate) fn status(id: usize) -> Vec<u8> {
    let node = LockNode::new();
    let guard = IFC.lock(&node);
    let mut out = Vec::new();
    let Some(ifc) = guard.for_conv(id) else {
        // Every ipifc conv has an Ipifc structure in the donor; an
        // unbound one prints the zeroed device line (empty devname,
        // maxtu 0, all parameters 0) and ipifcstate's no-lifc blank line.
        out.extend_from_slice(
            b"device  maxtu 0 sendra 0 recvra 0 mflag 0 oflag 0 maxraint 0 minraint 0 linkmtu 0 reachtime 0 rxmitra 0 ttl 0 routerlt 0 pktin 0 pktout 0 errin 0 errout 0\n\n",
        );
        return out;
    };
    out.extend_from_slice(b"device ");
    out.extend_from_slice(&ifc.devname);
    out.extend_from_slice(b" maxtu ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.maxtu)));
    out.push(b' ');
    out.extend_from_slice(b"sendra ");
    out.extend_from_slice(if ifc.sendra6 { b"1" } else { b"0" });
    out.push(b' ');
    out.extend_from_slice(b"recvra ");
    out.extend_from_slice(if ifc.recvra6 { b"1" } else { b"0" });
    out.extend_from_slice(b" mflag ");
    out.extend_from_slice(if ifc.mflag { b"1" } else { b"0" });
    out.extend_from_slice(b" oflag ");
    out.extend_from_slice(if ifc.oflag { b"1" } else { b"0" });
    out.extend_from_slice(b" maxraint ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.maxraint)));
    out.extend_from_slice(b" minraint ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.minraint)));
    out.extend_from_slice(b" linkmtu ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.linkmtu)));
    out.extend_from_slice(b" reachtime ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.reachtime)));
    out.extend_from_slice(b" rxmitra ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.rxmitra)));
    out.extend_from_slice(b" ttl ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.ttl)));
    out.extend_from_slice(b" routerlt ");
    out.extend_from_slice(&super::proto::dec(u64::from(ifc.routerlt)));
    let (pktin, pktout, errin, errout) = match ifc.ifindex {
        Some(i) => ether_pkt_counts(i),
        None => (ifc.pktin, ifc.pktout, ifc.errin, ifc.errout),
    };
    out.extend_from_slice(b" pktin ");
    out.extend_from_slice(&super::proto::dec(pktin));
    out.extend_from_slice(b" pktout ");
    out.extend_from_slice(&super::proto::dec(pktout));
    out.extend_from_slice(b" errin ");
    out.extend_from_slice(&super::proto::dec(errin));
    out.extend_from_slice(b" errout ");
    out.extend_from_slice(&super::proto::dec(errout));
    out.push(b'\n');
    for l in &ifc.lifcs {
        // "\t%-40I %-10M %-40I %-12lud %-12lud\n" (slineformat)
        out.push(b'\t');
        out.extend_from_slice(&pad_right(&format_ip(&l.local), 40));
        out.push(b' ');
        out.extend_from_slice(&pad_right(&format_mask(&l.mask), 10));
        out.push(b' ');
        out.extend_from_slice(&pad_right(&format_ip(&l.remote), 40));
        out.push(b' ');
        let lt = if l.validlt == u64::MAX { 4294967295 } else { l.validlt };
        out.extend_from_slice(&pad_left(&super::proto::dec(lt), 12));
        out.push(b' ');
        let pt = if l.preflt == u64::MAX { 4294967295 } else { l.preflt };
        out.extend_from_slice(&pad_left(&super::proto::dec(pt), 12));
        out.push(b'\n');
    }
    if ifc.lifcs.is_empty() {
        // ipifcstate's `if(ifc->lifc == nil) ... "\n"` arm.
        out.push(b'\n');
    }
    out
}

/// The ipifc `local` read (ipifclocal, ipifc.c:250-275): per-address
/// `"%-40.40I ->"` + the self-IPs linked to it (the loopback leg: the
/// address itself).
pub(crate) fn local(id: usize) -> Vec<u8> {
    let node = LockNode::new();
    let guard = IFC.lock(&node);
    let mut out = Vec::new();
    let Some(ifc) = guard.for_conv(id) else { return out };
    for l in &ifc.lifcs {
        out.extend_from_slice(&pad_right(&format_ip(&l.local), 40));
        out.extend_from_slice(b" ->");
        // The donor prepends each link (lifc->link), so local prints the
        // most recently added self first.
        for addr in l.links.iter().rev() {
            out.push(b' ');
            out.extend_from_slice(&pad_right(&format_ip(addr), 40));
        }
        out.push(b'\n');
    }
    out
}

// ---------------------------------------------------------------------------
// The devip-visible address tables (the donor's addselfcache/v4addroute
// shape — devip.rs serves the /net/ipselftab and /net/iproute reads).
// ---------------------------------------------------------------------------

/// The v6 loopback (::1) and the all-nodes multicast addresses the
/// donor links into every v6 lifc (ipifc.c:503-525).
const V6_LOOPBACK: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const V6_ALLNODES_N: [u8; 16] = [0xff, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
const V6_ALLNODES_L: [u8; 16] = [0xff, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];

/// ipv62smcast: ff02::1:ff00:0 | the low 24 bits of the address.
fn solicited_node(a: &[u8; 16]) -> [u8; 16] {
    let mut s = V6_ALLNODES_L;
    s[11] = 0x01;
    s[12] = 0xff;
    s[13] = a[13];
    s[14] = a[14];
    s[15] = a[15];
    s
}

/// The host mask for a self-cache address: v4-mapped targets use the
/// v4-mapped all-ones (so %M prints dotted and v4addroute's tail shape
/// holds); everything else all-bits.
fn self_host_mask(addr: &[u8; 16]) -> [u8; 16] {
    if is_v4(addr) { v4prefix_of(&[255, 255, 255, 255]) } else { [0xff; 16] }
}

fn route_kind(kind: SelKind) -> super::route::Kind {
    match kind {
        SelKind::Uni => super::route::Kind::Uni,
        SelKind::Bcast => super::route::Kind::Bcast,
        SelKind::Multi => super::route::Kind::Multi,
    }
}

/// Add one self-cache link for this lifc (addselfcache): the self entry,
/// its host route, and the lifclink record ipifclocal prints.  A repeat
/// of an address already linked to THIS lifc (the v4 class-mask
/// duplicates) adds nothing — the donor's lp->ref++ has no new link, and
/// the display count is links, not refs.
fn add_self_link(
    id: usize,
    lifc: &mut Lifc,
    addr: [u8; 16],
    kind: SelKind,
    ifindex: Option<usize>,
) -> Result<()> {
    if lifc.links.contains(&addr) {
        return Ok(());
    }
    super::selftab_add(addr, kind);
    super::route::add_self(addr, self_host_mask(&addr), addr, Some(id), ifindex, route_kind(kind))?;
    lifc.links.push(addr);
    Ok(())
}

/// Add the lifc's entries to the self-table + route table (ipifcadd's
/// tails): the unicast entry (Runi), for v4 the four broadcast/network
/// self-cache entries + the local route, for v6 the all-nodes and
/// solicited-node groups.  The local route add can only fail on
/// smoltcp's route-table overflow (never mirrored — it is not a default
/// route); propagate honestly.
fn add_address(id: usize, lifc: &mut Lifc, ifindex: Option<usize>) -> Result<()> {
    // The local route (ipifcadd's v4addroute: target = remote (the
    // net), mask, nexthop = remote, Rifc|Runi), refcounted across lifcs.
    super::route::add(lifc.remote, lifc.mask, lifc.remote, Some(id), ifindex)?;
    // addselfcache: the unicast self, then the family's derived entries.
    add_self_link(id, lifc, lifc.local, SelKind::Uni, ifindex)?;
    if is_v4(&lifc.local) || lifc.local == IP_NOADDR {
        // ipifc.c:481-504: subnet-directed broadcast + network with the
        // GIVEN mask, network-directed with the class mask, and the
        // all-ones broadcast.  Duplicate adds collapse in add_self_link.
        let mask = lifc.mask;
        let bcast1 = bor_not(&lifc.local, &mask);
        let net1 = mask_ip(&lifc.local, &mask);
        add_self_link(id, lifc, bcast1, SelKind::Bcast, ifindex)?;
        add_self_link(id, lifc, net1, SelKind::Bcast, ifindex)?;
        let dm = defmask(&lifc.local);
        let bcast2 = bor_not(&lifc.local, &dm);
        let net2 = mask_ip(&lifc.local, &dm);
        add_self_link(id, lifc, bcast2, SelKind::Bcast, ifindex)?;
        add_self_link(id, lifc, net2, SelKind::Bcast, ifindex)?;
        add_self_link(id, lifc, v4prefix_of(&[255, 255, 255, 255]), SelKind::Bcast, ifindex)?;
    } else {
        // ipifc.c:503-525: the all-nodes multicasts (node-local for ::1)
        // and the solicited-node group.
        if lifc.local == V6_LOOPBACK {
            add_self_link(id, lifc, V6_ALLNODES_N, SelKind::Multi, ifindex)?;
        }
        add_self_link(id, lifc, V6_ALLNODES_L, SelKind::Multi, ifindex)?;
        add_self_link(id, lifc, solicited_node(&lifc.local), SelKind::Multi, ifindex)?;
    }
    Ok(())
}

/// Remove the lifc's entries (ipifcremlifc's shape): every linked self
/// address (the last implier drops the shared entry and host route) and
/// the lifc's local route.
fn remove_address(lifc: &Lifc, ifindex: Option<usize>) {
    for addr in &lifc.links {
        super::selftab_remove(*addr);
        super::route::remove_ref(*addr, self_host_mask(addr), ifindex);
    }
    super::route::remove_ref(lifc.remote, lifc.mask, ifindex);
}

/// addmulti's self-cache arm (ipifcaddmulti): a membership on interface
/// address `ia` links the group into that lifc (the file-visible self
/// entry + host route).  No matching lifc is a quiet success (the donor
/// records the conv membership regardless).
pub(crate) fn add_multi_self(ia: &[u8; 16], ma: &[u8; 16]) {
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    let Ifcs { loopback, ethers } = &mut *guard;
    for ifc in core::iter::once(loopback).chain(ethers.iter_mut()).flatten() {
        let conv = ifc.conv;
        let ifindex = ifc.ifindex;
        if let Some(l) = ifc.lifcs.iter_mut().find(|l| l.local == *ia)
            && !l.links.contains(ma)
        {
            super::selftab_add(*ma, SelKind::Multi);
            let _ = super::route::add_self(
                *ma,
                self_host_mask(ma),
                *ma,
                Some(conv),
                ifindex,
                super::route::Kind::Multi,
            );
            l.links.push(*ma);
        }
    }
}

/// The membership teardown (ipifcremmulti / closeconv's sweep).
pub(crate) fn remove_multi_self(ia: &[u8; 16], ma: &[u8; 16]) {
    let node = LockNode::new();
    let mut guard = IFC.lock(&node);
    let Ifcs { loopback, ethers } = &mut *guard;
    for ifc in core::iter::once(loopback).chain(ethers.iter_mut()).flatten() {
        let ifindex = ifc.ifindex;
        if let Some(l) = ifc.lifcs.iter_mut().find(|l| l.local == *ia)
            && let Some(pos) = l.links.iter().position(|a| a == ma)
        {
            l.links.remove(pos);
            super::selftab_remove(*ma);
            super::route::remove_ref(*ma, self_host_mask(ma), ifindex);
        }
    }
}

/// The closeconv/drop_multi membership sweep.
pub(crate) fn drop_multi(memberships: &[([u8; 16], [u8; 16])]) {
    for (ma, ia) in memberships {
        remove_multi_self(ia, ma);
    }
}

/// (a & mask) | ~mask — the broadcast address for the mask.
fn bor_not(a: &[u8; 16], mask: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = (a[i] & mask[i]) | !mask[i];
    }
    out
}

/// The classful default mask (the donor's defmask): v4-mapped class
/// A/B/C by the first byte; v6 → all-bits.
fn defmask(ip: &[u8; 16]) -> [u8; 16] {
    let Some(v) = v4_of(ip) else { return [0xff; 16] };
    let m = match v[0] {
        0..=127 => [255, 0, 0, 0],
        128..=191 => [255, 255, 0, 0],
        _ => [255, 255, 255, 0],
    };
    v4prefix_of(&m)
}

/// The prefix length of a v4-mapped mask (count of 1 bits in the v4
/// tail).
fn mask_prefix_v4(mask: &[u8; 16]) -> u8 {
    let mut n = 0u8;
    for &b in &mask[12..16] {
        n += b.count_ones() as u8;
    }
    n
}

/// The prefix length of a full 16-byte mask (the v6 form — count of 1
/// bits across the whole mask; `add6`'s `/<plen>` and the v6 `add`'s
/// parse_ipmask shape).
fn mask_prefix(mask: &[u8; 16]) -> u8 {
    let mut n = 0u8;
    for &b in mask.iter() {
        n += b.count_ones() as u8;
    }
    n
}

/// Left-padding helper for the status line's `%12lud` fields.
fn pad_left(s: &[u8], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    if s.len() < width {
        out.resize(width - s.len(), b' ');
    }
    out.extend_from_slice(s);
    out
}

/// Right-padding helper for the status line's `%-40I`/`%-10M` fields.
fn pad_right(s: &[u8], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(s);
    if s.len() < width {
        out.resize(width, b' ');
    }
    out
}
