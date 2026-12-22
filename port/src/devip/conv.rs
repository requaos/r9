//! devip/conv.rs — the conversation model (contract §3; donor `ip.h`'s
//! `Conv` + `devip.c`'s lifecycle).  One fixed table per protocol
//! (const-new pattern — no allocation in the table itself), clone/open/
//! ref/close with the donor's semantics:
//!
//! - `conv_alloc` (Fsprotoclone): first free slot, full field reset,
//!   gc under pressure = force-hangup tcp convs whose socket is fully
//!   Closed (the donor's tcpgc → localclose: qhangup + wake; the slot's
//!   ownership is unchanged — an in-use slot is NEVER handed out) and
//!   the scan retries; exhaustion → Enodev
//!   ("no free devices" — the donor's cpuserver panic arm is absent:
//!   r9 has no cpuserver flag, the error is always Enodev).
//! - `conv_open` (devip.c:417-444): inuse++; enforces the owner on a
//!   live conv and re-stamps the opener on an idle reopen.
//! - `conv_close` (closeconv, devip.c:546-577): last close resets the
//!   conv — pending incall convs closed, state = Idle, queues drained,
//!   socket dropped from the seam's SocketSet (tcp LINGERS it instead:
//!   the close()'d socket stays in the core's linger list — driven by
//!   the seam's poll legs until State::Closed, then reaped — so the
//!   sequenced FIN and queued TX tail actually leave; the donor's tcb
//!   survives closeconv the same way), and any blocked readers woken
//!   (they re-check and read EOF — the donor's qclose arm).  The wake
//!   hook call is AFTER the table guard drops (netif's
//!   wake-after-drop discipline).
//! - The `Chan::dup` ref-bump (dat.rs's DEV_IP arm → `conv_ref`):
//!   rfork/dup'd fds must not double-decrement the conv at close.
//!
//! `TABLES` is unranked. Acquire `TABLES` before `STACK` and release
//! `STACK` before draining pending conversation wakes. Never hold either
//! lock across `block()`. `WaitPids::register` calls `prepare_block` before
//! publishing a pid; a subsequent wake on another CPU sets `wake_pending`
//! so `block()` returns without parking.

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use smoltcp::iface::SocketHandle;

use crate::mcslock::{Lock, LockNode};
use crate::{MAX_WAITERS, Result, WAKE_BATCH};

/// The five conv states (`ip.h:71-75` verbatim).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ConvState {
    Idle,
    Announcing,
    Announced,
    Connecting,
    Connected,
}

/// Use Plan 9's MAXTTL (`ip.h:44`), overriding smoltcp's default of 64.
pub(crate) const MAX_TTL: u32 = 255;

/// Fixed capacity per protocol, also bounded by the 64-bit pending-wake bitmap.
/// Clone exhaustion past the cap is Enodev (contract §3).
pub(crate) const NCONV: usize = 64;

/// The per-proto conv capacity (the fixed tables' length; host pins and
/// gate diagnostics read it without exposing `NCONV`).
pub fn conv_capacity() -> usize {
    NCONV
}

/// Protocol indices — the donor's registration order (9k k10cpu's
/// `ip +dev` section: tcp, udp, ipifc, icmp, icmp6), which fixes both
/// the QID packing's proto field and the /net listing order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Proto {
    Tcp,
    Udp,
    Ipifc,
    Icmp,
    Icmp6,
}

impl Proto {
    pub(crate) const ALL: [Proto; 5] =
        [Proto::Tcp, Proto::Udp, Proto::Ipifc, Proto::Icmp, Proto::Icmp6];

    pub(crate) fn index(self) -> u64 {
        match self {
            Proto::Tcp => 0,
            Proto::Udp => 1,
            Proto::Ipifc => 2,
            Proto::Icmp => 3,
            Proto::Icmp6 => 4,
        }
    }

    pub(crate) fn from_index(i: u64) -> Option<Proto> {
        match i {
            0 => Some(Proto::Tcp),
            1 => Some(Proto::Udp),
            2 => Some(Proto::Ipifc),
            3 => Some(Proto::Icmp),
            4 => Some(Proto::Icmp6),
            _ => None,
        }
    }

    /// The directory name in /net.
    pub(crate) fn name(self) -> &'static [u8] {
        match self {
            Proto::Tcp => b"tcp",
            Proto::Udp => b"udp",
            Proto::Ipifc => b"ipifc",
            Proto::Icmp => b"icmp",
            Proto::Icmp6 => b"icmpv6",
        }
    }
}

/// Each conversation owns a fixed waiter set with one slot per possible
/// process. PID zero marks an empty slot. Drain through a caller-provided
/// `WAKE_BATCH` buffer without allocating.
///
/// [`WaitPids::register`] is the devip-wide lost-wakeup
/// seam — EVERY blocked-reader registration in devip.rs, proto.rs and
/// netlog.rs funnels through it under its caller's table/queue lock, so
/// the 2-CPU `prepare_block`/`wake_pending` invariant lives in exactly
/// one place (see `register`).
pub(crate) struct WaitPids {
    pids: [u64; MAX_WAITERS],
    /// Registrations dropped because the set was full.
    dropped: u64,
}

impl WaitPids {
    /// (pub(crate) for netlog.rs's blocked-reader set — the same shape.)
    pub(crate) const fn new() -> WaitPids {
        WaitPids { pids: [0; MAX_WAITERS], dropped: 0 }
    }

    /// Register under the table or queue lock. `prepare_block` clears the current
    /// proc's `wake_pending` BEFORE the pid becomes wake-targetable —
    /// any wake from the other CPU landing after the insertion (or after
    /// an earlier registration this call re-affirms) sets the flag, and
    /// the arch `block()` consumes it instead of
    /// parking.  The clear runs even when the insert is a no-op (the
    /// loop re-registers before EVERY block, and a wake can have landed
    /// since the predicate re-test).
    pub(crate) fn register(&mut self, pid: u64) {
        crate::smp::prepare_block();
        if pid == 0 || self.pids.contains(&pid) {
            return;
        }
        if let Some(slot) = self.pids.iter_mut().find(|p| **p == 0) {
            *slot = pid;
        } else {
            // Report overflow: a caller waiting without a slot may miss its wake.
            self.dropped += 1;
            crate::println!(
                "devip: conv waiter set full — registration for pid {pid} dropped (total dropped {})",
                self.dropped
            );
        }
    }

    /// Drain up to `out.len()` pids starting at `*cursor`, clearing each
    /// drained slot and advancing `*cursor` monotonically toward
    /// `MAX_WAITERS` — one full pass in [`WAKE_BATCH`] chunks, bounded
    /// even if a woken proc re-registers into an earlier slot.
    pub(crate) fn take_from(&mut self, cursor: &mut usize, out: &mut [u64]) -> usize {
        let mut n = 0;
        while *cursor < self.pids.len() && n < out.len() {
            let p = &mut self.pids[*cursor];
            *cursor += 1;
            if *p != 0 {
                out[n] = *p;
                *p = 0;
                n += 1;
            }
        }
        n
    }

    /// Drain the whole set into `out` (a syscall-context caller's own
    /// Vec, as ipifc's unbind sweep and the stale-close sweep collect
    /// pids) — no stack buffer, however large the set.
    pub(crate) fn drain_into(&mut self, out: &mut Vec<u64>) {
        for p in self.pids.iter_mut() {
            if *p != 0 {
                out.push(*p);
                *p = 0;
            }
        }
    }

    /// Drain the set into `out` from index 0 — returns the count; every
    /// drained slot clears.
    #[cfg(test)]
    pub(crate) fn take(&mut self, out: &mut [u64]) -> usize {
        let mut cursor = 0;
        self.take_from(&mut cursor, out)
    }

    /// Number of registrations dropped at capacity.
    #[cfg(test)]
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// One conversation (the donor's `Conv`, `ip.h:170-221`).  The smoltcp
/// socket handle indexes the seam's SocketSet; it exists only once the
/// conv is connected/announced (the endpoint is known then) — an Idle
/// conv has no socket.
pub(crate) struct Conv {
    /// Open reference count (the donor's inuse; clone sets 1,
    /// ctl/data/err open and Chan::dup bump, close decrements).
    pub(crate) inuse: usize,
    pub(crate) state: ConvState,
    /// The conv files' mode (0660 from clone per Fsprotoclone; the
    /// donor's ipwstat could change it — wstat is loud-None this era,
    /// so the field is a constant surface).
    pub(crate) perm: u32,
    /// The conv's owner; `None` while idle (`"network"`).
    pub(crate) owner: Option<crate::devperm::OwnerMeta>,
    /// 16-byte IPv6-form addresses (v4 mapped under v4prefix).
    pub(crate) laddr: [u8; 16],
    pub(crate) raddr: [u8; 16],
    pub(crate) lport: u16,
    pub(crate) rport: u16,
    pub(crate) ttl: u32,
    pub(crate) tos: u32,
    /// `connect …!r` — restricted local port (600..1024 cycling).
    pub(crate) restricted: bool,
    /// udp: don't break the conv on ICMP errors (the advise gate).
    pub(crate) ignoreadvice: bool,
    /// 0 = off; 7 = udp's 52-byte Udphdr prefix mode; 6 = icmpv6's
    /// 40-byte prefix mode. Selected by the protocol's `headers` verb.
    pub(crate) headers: u8,
    pub(crate) maxfragsize: u32,
    /// The conv's primary smoltcp socket (the seam's SocketSet), once
    /// connected or announced.
    pub(crate) sock: Option<SocketHandle>,
    /// Core selected at socket creation. The accept pool records its own selection.
    pub(crate) sel: super::stack::CoreSel,
    /// Optional interface scope selected before a UDP connect/announce.
    pub(crate) ifindex: Option<usize>,
    /// Extra sockets for a wildcard announce bound across interfaces;
    /// `sock`/`sel` remain the primary (first) interface's socket.
    pub(crate) extra_socks: Vec<(super::stack::CoreSel, SocketHandle)>,
    /// The per-conv error queue (Qmsg — one message per read).  UDP
    /// ICMP advice hangups land here (§6); read blocks when empty.
    pub(crate) errq: VecDeque<Vec<u8>>,
    /// Incoming conversations queued for a listen-file open.
    pub(crate) incall: VecDeque<usize>,
    /// Waiters woken on close belong to this conversation alone.
    pub(crate) waiters: WaitPids,
    /// Multicast memberships as (group, interface address) pairs for close-time cleanup.
    pub(crate) mcast: Vec<([u8; 16], [u8; 16])>,
    /// Ever allocated (the donor's permanent-slot shape: a cloned conv
    /// keeps its slot — and its listing entry — after close; conv_alloc
    /// reuses the slot but the mark persists).
    pub(crate) allocated: bool,
    /// udp's Fsnewcall: the ANNOUNCED conv that spawned this one (None
    /// for clone-allocated convs).  The spawned conv's datagrams arrive
    /// on the announcer's socket — its read drains that socket first.
    pub(crate) announcer: Option<usize>,
    /// udp's devip-side datagram queue (the donor's per-conv rq):
    /// datagrams drained off the announcer's socket land here for
    /// spawned convs.  (Headers-mode and connected convs read their
    /// smoltcp socket directly — no queue.)
    pub(crate) dataq: VecDeque<Vec<u8>>,
    /// udp's advise hangup (udpadvise's qhangup): set by
    /// proto::udp_advise unless ignoreadvice; data reads/writes fail
    /// while set (sticky until close — the donor's qhangup shape).
    /// tcp reuses the field for its hangup markers (the connect-failure
    /// reason, the announcer's close/hangup — the donor's qhangup(rq)
    /// arm; the listen open's "listen hungup" re-check reads it).
    pub(crate) hangup: Option<Vec<u8>>,
    /// tcp's accept pools (contract §12.3): the ANNOUNCED conv owns one
    /// pool per announced interface; the listen-file open pops a
    /// connected member and its pool refills.  Torn down at conv close
    /// (and at the announcer's close/hangup ctl).
    pub(crate) pools: Vec<super::stack::AcceptPool>,
    /// tcp: the bridge observed Established on this conv (the CurrEstab
    /// stats bookkeeping — set at connect-wait success and at accept-pop,
    /// decremented at conv close).
    pub(crate) estab: bool,
    /// tcp's `checksum <n>` record (tcpsetchecksum: n==0 → nochecksum).
    /// smoltcp computes checksums regardless of the recorded value.
    pub(crate) nochecksum: bool,
    /// The proto's own `inuse` hook (Fsprotoclone's `p->inuse`): an ipifc
    /// conv that bound a medium (ipifcinuse, ipifc.c:272-278) stays in
    /// use after its last close, so a clone never hands it out.  Set by
    /// `ipifc::bind`, cleared by `ipifc::unbind`; a close keeps it.
    pub(crate) bound: bool,
}

impl Conv {
    const fn new() -> Conv {
        Conv {
            inuse: 0,
            state: ConvState::Idle,
            perm: 0o660,
            owner: None,
            laddr: [0; 16],
            raddr: [0; 16],
            lport: 0,
            rport: 0,
            ttl: MAX_TTL,
            tos: 0,
            restricted: false,
            ignoreadvice: false,
            headers: 0,
            maxfragsize: 0,
            sock: None,
            sel: super::stack::CoreSel::Loopback,
            ifindex: None,
            extra_socks: Vec::new(),
            errq: VecDeque::new(),
            incall: VecDeque::new(),
            waiters: WaitPids::new(),
            mcast: Vec::new(),
            allocated: false,
            announcer: None,
            dataq: VecDeque::new(),
            hangup: None,
            pools: Vec::new(),
            estab: false,
            nochecksum: false,
            bound: false,
        }
    }

    /// The clone-time reset (Fsprotoclone, devip.c:1324-1339): every
    /// field back to its freshly-allocated value, queues reopened
    /// (drained) for the next cloner.  The `allocated` mark survives
    /// (the donor's conv slots are permanent once allocated), and so does
    /// `bound`: conv_open's revival of a bound ipifc conv is still bound.
    /// (pub(crate) for proto.rs's tcp_gc — the gc steals the slot by
    /// the same reset.)
    pub(crate) fn reset(&mut self) {
        let (was, bound) = (self.allocated, self.bound);
        *self = Conv::new();
        self.allocated = was;
        self.bound = bound;
        self.inuse = 1;
    }

    /// All of this conv's sockets, primary first.
    pub(crate) fn sockets(&self) -> Vec<(super::stack::CoreSel, SocketHandle)> {
        let mut out = Vec::with_capacity(1 + self.extra_socks.len());
        if let Some(h) = self.sock {
            out.push((self.sel, h));
        }
        out.extend_from_slice(&self.extra_socks);
        out
    }

    /// Whether any socket/pool of this conv lives on `sel`.
    pub(crate) fn touches_sel(&self, sel: super::stack::CoreSel) -> bool {
        (self.sock.is_some() && self.sel == sel)
            || self.extra_socks.iter().any(|(s, _)| *s == sel)
            || self.pools.iter().any(|p| p.sel() == sel)
    }

    /// Whether this conv holds any socket or accept pool.
    pub(crate) fn has_socket_state(&self) -> bool {
        self.sock.is_some() || !self.extra_socks.is_empty() || !self.pools.is_empty()
    }

    /// The close-time reset (closeconv): same surface, inuse stays 0,
    /// the allocated mark and a medium binding survive (unbindonclose is
    /// 0 for both mediums).
    fn close_reset(&mut self) {
        let (was, bound) = (self.allocated, self.bound);
        *self = Conv::new();
        self.allocated = was;
        self.bound = bound;
    }
}

/// The per-proto tables + the restricted-port cyclers (donor's
/// `p->nextrport`, one per proto).
pub(crate) struct ConvTables {
    pub tcp: [Conv; NCONV],
    pub udp: [Conv; NCONV],
    pub ipifc: [Conv; NCONV],
    pub icmp: [Conv; NCONV],
    pub icmp6: [Conv; NCONV],
    nextrport: [u16; 5],
}

impl ConvTables {
    const fn new() -> ConvTables {
        ConvTables {
            tcp: [const { Conv::new() }; NCONV],
            udp: [const { Conv::new() }; NCONV],
            ipifc: [const { Conv::new() }; NCONV],
            icmp: [const { Conv::new() }; NCONV],
            icmp6: [const { Conv::new() }; NCONV],
            nextrport: [600; 5],
        }
    }

    pub(crate) fn table_mut(&mut self, p: Proto) -> &mut [Conv; NCONV] {
        match p {
            Proto::Tcp => &mut self.tcp,
            Proto::Udp => &mut self.udp,
            Proto::Ipifc => &mut self.ipifc,
            Proto::Icmp => &mut self.icmp,
            Proto::Icmp6 => &mut self.icmp6,
        }
    }

    pub(crate) fn table(&self, p: Proto) -> &[Conv; NCONV] {
        match p {
            Proto::Tcp => &self.tcp,
            Proto::Udp => &self.udp,
            Proto::Ipifc => &self.ipifc,
            Proto::Icmp => &self.icmp,
            Proto::Icmp6 => &self.icmp6,
        }
    }
}

/// Unranked conversation tables. Acquire before `STACK` when both are needed.
pub(crate) static TABLES: Lock<ConvTables> = Lock::new("devipconv", ConvTables::new());

/// The clone-open allocation (Fsprotoclone): first slot with
/// inuse == 0; a gc pass under pressure (the donor's p->gc — tcpgc —
/// force-HANGS-UP stale convs: localclose's qhangup+wake, slot ownership
/// unchanged — the owner errors out and closes, freeing the slot at ITS
/// close) and the scan RETRIES; exhaustion → Enodev ("no free devices").
/// An in-use slot is never handed out. Returns the conv id;
/// the caller (devip::open) rewrites the chan's qid to QID(p, id, Qctl).
pub(crate) fn conv_alloc(p: Proto) -> Result<usize> {
    let caller = crate::devperm::Caller::current();
    let mut gc_wakes: Vec<u64> = Vec::new();
    let r = {
        let node = LockNode::new();
        let mut t = TABLES.lock(&node);
        let mut alloc = first_free(&mut t, p);
        // The gc pass under pressure (contract §3/§5.4).  icmp/udp have
        // no gc (p->gc is nil there) — the donor falls straight to the
        // Enodev arm for them.
        if alloc.is_none() && p == Proto::Tcp {
            let (hung, pids) = super::proto::tcp_gc(&mut t);
            gc_wakes = pids;
            if hung {
                alloc = first_free(&mut t, p);
            }
        }
        match alloc {
            Some(id) => {
                t.table_mut(p)[id].owner =
                    Some(crate::devperm::OwnerMeta::from_caller(&caller, 0o660));
                Ok(id)
            }
            None => Err("no free devices"),
        }
    };
    // The gc's woken waiters — AFTER the table guard drops (the
    // wake-after-drop discipline).
    if !gc_wakes.is_empty()
        && let Ok(h) = super::stack::hooks()
    {
        (h.wake)(&gc_wakes);
    }
    r
}

/// The first-free-slot scan (Fsprotoclone's walk): a slot no process
/// holds (`inuse == 0`) and its proto no longer uses (`!bound`) resets to
/// the clone-time surface and returns its id.
fn first_free(t: &mut ConvTables, p: Proto) -> Option<usize> {
    let table = t.table_mut(p);
    for (id, c) in table.iter_mut().enumerate() {
        if c.inuse == 0 && !c.bound {
            c.reset();
            c.allocated = true;
            return Some(id);
        }
    }
    None
}

/// The allocated-slot map for the walk/listing (the donor lists conv
/// dirs for every allocated slot regardless of inuse).
pub(crate) fn conv_allocated(p: Proto) -> [bool; NCONV] {
    let node = LockNode::new();
    let t = TABLES.lock(&node);
    let mut out = [false; NCONV];
    for (i, c) in t.table(p).iter().enumerate() {
        out[i] = c.allocated;
    }
    out
}

/// Fsnewcall (devip.c:1385-1426): clone a conv off the announced one to
/// carry an incoming datagram's quad — raddr/rport from the sender,
/// laddr/lport from the announcer, state Connected, appended to the
/// announcer's incall queue.  Returns the new conv's id; None on table
/// exhaustion (the donor drops the datagram on a full incall — the
/// caller counts/logs it).  The caller holds the table lock (the udp
/// RX drain's TABLES → STACK nesting discipline: spawn+dispatch happen
/// under TABLES; the wake runs after it drops). The 64-slot protocol
/// table fills before the donor's Maxincall=128 limit.
pub(crate) fn fs_new_call(
    t: &mut ConvTables,
    p: Proto,
    announcer: usize,
    sel: super::stack::CoreSel,
    raddr: [u8; 16],
    rport: u16,
    laddr: [u8; 16],
    lport: u16,
) -> Option<usize> {
    let id = {
        let table = t.table(p);
        let mut free = None;
        for (id, c) in table.iter().enumerate() {
            if c.inuse == 0 {
                free = Some(id);
                break;
            }
        }
        free?
    };
    let owner = t.table(p)[announcer].owner.clone();
    {
        let c = &mut t.table_mut(p)[id];
        c.reset();
        c.allocated = true;
        c.owner = owner;
        c.raddr = raddr;
        c.rport = rport;
        c.laddr = laddr;
        c.lport = lport;
        c.state = ConvState::Connected;
        c.announcer = Some(announcer);
        c.sel = sel;
    }
    t.table_mut(p)[announcer].incall.push_back(id);
    Some(id)
}

/// The tcp incoming-call materialization (contract §3's listen semantics
/// over §12.3's accept pool): like Fsnewcall but carries the POPPED pool
/// member's socket — the pool IS the tcp incall queue, so there is NO
/// incall push here (the listen open's pop is the dequeue).  The new conv
/// is Connected with the member's bound quad; its data path reads/writes
/// the socket directly.  None on table exhaustion (the caller RSTs and
/// drops the member — the donor drops the call on a full incall).
pub(crate) fn fs_new_call_tcp(
    t: &mut ConvTables,
    announcer: usize,
    sel: super::stack::CoreSel,
    sock: SocketHandle,
    raddr: [u8; 16],
    rport: u16,
    laddr: [u8; 16],
    lport: u16,
) -> Option<usize> {
    let id = {
        let table = t.table(Proto::Tcp);
        let mut free = None;
        for (id, c) in table.iter().enumerate() {
            if c.inuse == 0 {
                free = Some(id);
                break;
            }
        }
        free?
    };
    {
        // The accepted socket stays in its announcer pool's core.
        let owner = t.table(Proto::Tcp)[announcer].owner.clone();
        let c = &mut t.table_mut(Proto::Tcp)[id];
        c.reset();
        c.allocated = true;
        c.owner = owner;
        c.raddr = raddr;
        c.rport = rport;
        c.laddr = laddr;
        c.lport = lport;
        c.state = ConvState::Connected;
        c.announcer = Some(announcer);
        c.sock = Some(sock);
        c.sel = sel;
    }
    Some(id)
}

/// Re-open a conv's file (devip.c:417-444): inuse++, enforcing the
/// live owner; a closed-but-allocated conv is REOPENED in its
/// closeconv-reset state (the donor's ipopen Qctl/Qdata arm has no
/// allocated check — the slot persists and inuse 0→1 revives it).
/// Enodev-shaped when the slot was never clone-allocated (unreachable
/// via walk; defensive).
pub(crate) fn conv_open(p: Proto, id: usize, mode: u32) -> Result<()> {
    let caller = crate::devperm::Caller::current();
    let node = LockNode::new();
    let mut t = TABLES.lock(&node);
    let table = t.table_mut(p);
    if id >= NCONV || !table[id].allocated {
        return Err("no free devices");
    }
    if table[id].inuse == 0 {
        table[id].reset();
        table[id].allocated = true;
        table[id].owner = Some(crate::devperm::OwnerMeta::from_caller(&caller, 0o660));
    } else {
        if let Some(owner) = &table[id].owner {
            crate::devperm::check_open(&caller, owner, mode, false)?;
        } else if !caller.is_single_user() {
            return Err("permission denied");
        }
        table[id].inuse += 1;
    }
    Ok(())
}

/// dat.rs Chan::dup's bump for an open conv file (the devether
/// ref_open precedent): every value copy of an OPEN conv file is a new
/// open reference, or rfork/dup'd fds would double-decrement the conv
/// at close.
pub(crate) fn conv_ref(p: Proto, id: usize) {
    if id >= NCONV {
        return;
    }
    let node = LockNode::new();
    let mut t = TABLES.lock(&node);
    let table = t.table_mut(p);
    if table[id].inuse > 0 {
        table[id].inuse += 1;
    }
}

/// The last-close reset (closeconv, devip.c:546-577): inuse--; at zero
/// the conv resets — pending incall convs closed, socket dropped from
/// the seam's SocketSet, queues drained, state = Idle — and blocked
/// readers wake to EOF (the donor's qclose → qwait-returns-0 arm).
/// The wake hook runs AFTER the table guard drops (never across
/// PROC_TABLE).
pub(crate) fn conv_close(p: Proto, id: usize) {
    if id >= NCONV {
        return;
    }
    // The first chunk of waiters leaves the set under the table guard,
    // as the whole set once did; the rest follow chunk by chunk once it
    // has dropped (`wake_conv_from`) — a 2,048-slot set never sits on
    // the stack.  A close that is not the last returns before they are
    // set.
    let mut pids = [0u64; WAKE_BATCH];
    let mut cursor;
    let nwake;
    let mut tcp_drove_close = false;
    let mcast_members;
    {
        let node = LockNode::new();
        let mut t = TABLES.lock(&node);
        // The decrement + last-close test.
        {
            let c = &mut t.table_mut(p)[id];
            if c.inuse > 0 {
                c.inuse -= 1;
            }
            if c.inuse != 0 {
                return;
            }
        }
        // TABLES → STACK (the documented nesting): drop the conv's
        // socket while the table guard is held.
        let (sock, extras, pools, sel, mcast) = {
            let table = t.table_mut(p);
            let (incall, sock, extras, pools, estab, sel, mcast) = {
                let c = &mut table[id];
                cursor = 0;
                nwake = c.waiters.take_from(&mut cursor, &mut pids);
                (
                    core::mem::take(&mut c.incall),
                    c.sock.take(),
                    core::mem::take(&mut c.extra_socks),
                    core::mem::take(&mut c.pools),
                    c.estab,
                    c.sel,
                    core::mem::take(&mut c.mcast),
                )
            };
            // Close pending incall convs (no listen will ever happen —
            // closeconv's incall sweep): their last-close shape runs
            // inline (idle tables, no fds reference them).
            for nid in incall {
                table[nid].close_reset();
            }
            // tcp's CurrEstab unwind (the bridge counted the conv as
            // established; close leaves the state).
            if p == Proto::Tcp && estab {
                super::proto::tcp_curr_estab_dec();
            }
            (sock, extras, pools, sel, mcast)
        };
        mcast_members = mcast;
        // The proto close hook BEFORE the reset (the donor's
        // closeconv order: `cv->p->close(cv); cv->state = Idle`).
        // ipifc's unbind-on-close discipline is the medium's flag —
        // loopback has unbindonclose = 0, so the binding PERSISTS
        // across ctl close; see ipifc.rs.
        if p == Proto::Ipifc {
            super::ipifc::close_conv(&mut t, id);
        }
        // tcp: the pool (an announcer) tears down — every member socket
        // aborted + removed, never a live-socket leak (the donor's
        // closeconv sweeps its incall convs; r9's pool members are
        // sockets until popped).
        for pool in pools {
            pool.teardown();
        }
        for (esel, h) in extras {
            let node = LockNode::new();
            let mut g = super::stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(esel) {
                core.sockets.remove(h);
            }
        }
        // Drop the conv's socket from the seam's SocketSet (the
        // TABLES → STACK nesting — the cell is entered, the socket
        // handled, and the guard dropped, all under the table guard).
        // tcp closes GRACEFULLY first (the donor's closeconv → tcpclose:
        // close() sequences the FIN after the queued data, so the peer's
        // read EOFs) and the socket LINGERS in the core's set (the
        // donor's tcb survives closeconv until the FIN is acked or aged
        // out): smoltcp's close() only TRANSITIONS the state machine —
        // removing the socket here would destroy the queued FIN (and any
        // unsent TX tail) before any poll could emit it, and the peer
        // would never see EOF.  drive_stack (below, and the deadline
        // leg) drives the lingering socket; the seam reaps it once it
        // reaches State::Closed.  udp/icmp have no close handshake —
        // their sockets remove immediately.
        if let Some(h) = sock {
            let node = LockNode::new();
            let mut g = super::stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                if p == Proto::Tcp {
                    let s = core.sockets.get_mut::<smoltcp::socket::tcp::Socket>(h);
                    s.close();
                    core.linger.push(h);
                    tcp_drove_close = true;
                } else {
                    core.sockets.remove(h);
                }
            }
        }
        // Reset to the clone-time surface (closeconv: state = Idle,
        // owner = "network" — None — perm 0660, queues
        // drained/reopened for the next cloner; the allocated mark
        // survives).
        t.table_mut(p)[id].close_reset();
    }
    // Closeconv's multicast sweep: drop every membership's self link and
    // host route.  AFTER the table guard dropped (IFC is the outer lock
    // on the ipifc-add path; TABLES is never held across it).
    super::ipifc::drop_multi(&mcast_members);
    wake_conv_from(p, id, pids, nwake, cursor);
    // Emit the FIN (the close sequenced it into the egress queue) — after
    // every guard dropped (the seam's wake-after-drop discipline).
    if tcp_drove_close {
        super::stack::drive_stack();
    }
}

/// Wake the conv's blocked readers (connect/announce completion and the
/// proto's hangup paths — a reader that blocked before the socket
/// existed re-checks and registers on the now-real socket).
pub(crate) fn wake_conv(p: Proto, id: usize) {
    wake_conv_from(p, id, [0u64; WAKE_BATCH], 0, 0);
}

/// Wake `pids[..nwake]` — a chunk already taken under a guard that has
/// dropped — then finish draining the conv's waiters from `cursor` to
/// `MAX_WAITERS` in [`WAKE_BATCH`] chunks: TABLES is taken for one chunk
/// at a time and released before every wake call (never held across
/// `PROC_TABLE`).
fn wake_conv_from(
    p: Proto,
    id: usize,
    mut pids: [u64; WAKE_BATCH],
    mut nwake: usize,
    mut cursor: usize,
) {
    let mut cached_hooks = None;
    loop {
        if nwake > 0 {
            if cached_hooks.is_none() {
                cached_hooks = super::stack::hooks().ok();
            }
            if let Some(h) = cached_hooks {
                (h.wake)(&pids[..nwake]);
            }
        }
        if cursor >= MAX_WAITERS {
            break;
        }
        let node = LockNode::new();
        let mut t = TABLES.lock(&node);
        nwake = t.table_mut(p)[id].waiters.take_from(&mut cursor, &mut pids);
    }
}

/// Is the lport in use by another conv of this proto (donor's
/// lportinuse)?
fn lport_in_use(table: &[Conv; NCONV], lport: u16) -> bool {
    table.iter().any(|c| c.inuse > 0 && c.lport == lport)
}

/// Pick a local port (setlport, devip.c:778-825): restricted convs
/// cycle 600..1024; unrestricted pick a RANDOM port in [32768, 65536)
/// ([man-vs-src]: the man's "starting at 5000" is not the source).
/// Restricted selection scans the range; unrestricted selection tries
/// at most 64 random candidates, which may repeat.
pub(crate) fn setlport(t: &mut ConvTables, p: Proto, id: usize) -> Result<()> {
    let table_idx = p.index() as usize;
    if t.table(p)[id].restricted {
        // Restricted ports cycle 600..1024 (the donor's nextrport).
        for _ in 0..(1024 - 600) {
            let cand = if !(600..1024).contains(&t.nextrport[table_idx]) { 600 } else { t.nextrport[table_idx] };
            t.nextrport[table_idx] = cand + 1;
            if !lport_in_use(t.table(p), cand) {
                t.table_mut(p)[id].lport = cand;
                return Ok(());
            }
        }
        return Err("no free devices");
    }
    for _ in 0..64 {
        let cand = 32768 + (prng_next() % 32768) as u16;
        if !lport_in_use(t.table(p), cand) {
            t.table_mut(p)[id].lport = cand;
            return Ok(());
        }
    }
    Err("no free devices")
}

/// The quad-uniqueness check (setluniqueport, devip.c:731-759): another
/// Connected/Announced conv with the same quad and overlapping interface
/// scope → "address in use". Distinct explicitly scoped NICs may share a port.
pub(crate) fn setluniqueport(t: &mut ConvTables, p: Proto, id: usize, lport: u16) -> Result<()> {
    let (raddr, rport, laddr, ifindex) = {
        let c = &t.table(p)[id];
        (c.raddr, c.rport, c.laddr, c.ifindex)
    };
    for (x, xp) in t.table(p).iter().enumerate() {
        if x == id {
            continue;
        }
        let scopes_overlap = match (ifindex, xp.ifindex) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        if xp.inuse > 0
            && matches!(xp.state, ConvState::Connected | ConvState::Announced)
            && xp.lport == lport
            && xp.rport == rport
            && xp.raddr == raddr
            && xp.laddr == laddr
            && scopes_overlap
        {
            return Err("address in use");
        }
    }
    t.table_mut(p)[id].lport = lport;
    Ok(())
}

/// Local-port selection uses xorshift64* seeded from the tick clock.
fn prng_next() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static STATE: AtomicU64 = AtomicU64::new(0);
    let mut x = STATE.load(Ordering::Relaxed);
    if x == 0 {
        x = super::stack::ticks_for_seed() ^ 0x9e37_79b9_7f4a_7c15;
        if x == 0 {
            x = 0x2545_f491_4f6c_dd1d;
        }
    }
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    STATE.store(x, Ordering::Relaxed);
    x.wrapping_mul(0x2545_f491_4f6c_dd1d)
}

/// The conv-number read content (devip.c:642-647's `"%lud"` — PLAIN
/// decimal, no padding; NOT devether's NUMSIZE-padded readnum).
pub(crate) fn ctl_number_content(id: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut v = id;
    if v == 0 {
        out.push(b'0');
    }
    while v > 0 {
        out.insert(0, b'0' + (v % 10) as u8);
        v /= 10;
    }
    out
}
