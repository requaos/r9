//! devip — the IP protocol device `#I`: `/net` over event-driven smoltcp
//! sockets. See `docs/devip-contract.md` for Plan 9 compatibility.
//!
//! `conv` owns the conversation tables, `proto` handles ICMP, ICMPv6, UDP
//! and TCP, and `ipifc` manages addresses and bindings. `stack` drives the
//! devices in `phyadapt`. The `RawWaker` bridge lives at crate root as
//! `crate::devip_waker` because this module forbids unsafe code.
//!
//! THE TREE (contract §1-§3): three levels — the top directory (files
//! arp/iproute/ipselftab/ndb/log + proto dirs), one directory per protocol
//! (clone/stats + a numbered dir per allocated conv), one directory per
//! conversation (ctl/data/err/listen/local/remote/status, + snoop for
//! ipifc).  Qids pack as `QID(p,c,y) = (p<<17)|(c<<5)|y` with the donor's
//! field widths (Logtype=5, Logconv=12, Logproto=8) — devip's OWN scheme,
//! never netif's NETQID.
//!
//! At the top level, arp/iproute read their devip-owned
//! tables and take the contract's write verbs; ipselftab reads the live
//! self-table (the ipifc `add` path populates it); ndb is the real
//! 1024-byte buffer (append-at-offset, vers bump, OWRITE|OTRUNC zeroes,
//! Eio past end); log (0666) blocks on the bounded netlog line queue.
//! The protocol directories are tcp, udp, ipifc, icmp and icmpv6.
//!
//! The device exposes stack zero. Stat reports the conversation owner as
//! `glenda` while in use and `network` after close. File operations and
//! the Ethernet poller can drain deferred work outside IRQ context.

extern crate alloc;

use alloc::vec::Vec;

use core::sync::atomic::{AtomicBool, Ordering};

use crate::dat::{Chan, Qid, DEV_IP, OREAD};
use crate::mcslock::{Lock, LockNode};
use crate::Result;

pub mod arp;
pub mod conv;
pub mod ipifc;
pub mod medium;
pub mod netlog;
pub mod phyadapt;
pub mod proto;
pub mod route;
pub mod stack;

// The virtio-net interrupt handler signals pending RX through this entry.
pub use stack::note_rx_pending;

use conv::Proto;

// ---------------------------------------------------------------------------
// The qid scheme (contract §1; devip.c:35-49 verbatim field widths).
// ---------------------------------------------------------------------------

pub(crate) const MASKTYPE: u64 = 31;
pub(crate) const MASKCONV: u64 = 4095;
pub(crate) const MASKPROTO: u64 = 255;
const SHIFTCONV: u64 = 5;
const SHIFTPROTO: u64 = 17;

/// QID(p,c,y) = (p<<17)|(c<<5)|y.
pub(crate) const fn qid(p: u64, c: u64, y: u64) -> u64 {
    (p << SHIFTPROTO) | (c << SHIFTCONV) | y
}

/// TYPE(q) = q & Masktype.
pub(crate) const fn qtype(q: u64) -> u64 {
    q & MASKTYPE
}

/// CONV(q) = (q >> 5) & Maskconv.
pub(crate) const fn qconv(q: u64) -> u64 {
    (q >> SHIFTCONV) & MASKCONV
}

/// PROTO(q) = (q >> 17) & Maskproto.
pub(crate) const fn qproto(q: u64) -> u64 {
    (q >> SHIFTPROTO) & MASKPROTO
}

// The type tags (devip.c:9-33).
pub(crate) const QTOPDIR: u64 = 1;
pub(crate) const QARP: u64 = 2;
pub(crate) const QNDB: u64 = 3;
pub(crate) const QIPROUTE: u64 = 4;
pub(crate) const QIPSELFTAB: u64 = 5;
pub(crate) const QLOG: u64 = 6;
pub(crate) const QPROTODIR: u64 = 7;
pub(crate) const QCLONE: u64 = 8;
pub(crate) const QSTATS: u64 = 9;
pub(crate) const QCONVDIR: u64 = 10;
pub(crate) const QCTL: u64 = 11;
pub(crate) const QDATA: u64 = 12;
pub(crate) const QERR: u64 = 13;
pub(crate) const QLISTEN: u64 = 14;
pub(crate) const QLOCAL: u64 = 15;
pub(crate) const QREMOTE: u64 = 16;
pub(crate) const QSTATUS: u64 = 17;
pub(crate) const QSNOOP: u64 = 18;

/// Plan 9 Qid type bytes (sys/include/libc.h).
const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

/// The top-level fixed files (ip1gen's set): (name, tag, mode).
const TOP_FILES: [(&[u8], u64, u32); 5] = [
    (b"arp", QARP, 0o664),
    (b"ndb", QNDB, 0o666),
    (b"iproute", QIPROUTE, 0o664),
    (b"ipselftab", QIPSELFTAB, 0o444),
    (b"log", QLOG, 0o666),
];

/// The conv-dir files (ip3gen's set): (name, tag).  ctl/data/err/listen
/// carry the conv's perm (0660); local/remote/status are 0444; snoop is
/// ipifc-only, 0400.
const CONV_FILES: [(&[u8], u64); 8] = [
    (b"ctl", QCTL),
    (b"data", QDATA),
    (b"err", QERR),
    (b"listen", QLISTEN),
    (b"local", QLOCAL),
    (b"remote", QREMOTE),
    (b"status", QSTATUS),
    (b"snoop", QSNOOP),
];

/// The proto-dir fixed files (ip2gen's set): (name, tag, mode).
const PROTO_FILES: [(&[u8], u64, u32); 2] = [(b"clone", QCLONE, 0o666), (b"stats", QSTATS, 0o444)];

// ---------------------------------------------------------------------------
// The Fs-level state (the donor's `Fs` struct): ndb buffer + version, the
// route table, the self-table, the arp view, the netlog flags.  Syscall-
// context mcslock; a LEAF (never held across block(); never nested with
// TABLES/STACK — its readers/writers take it alone).
// ---------------------------------------------------------------------------

/// The routetype class of a self-table entry (Runi / Rbcast / Rmulti —
/// the flags ipself carries into ipselftab's %4.4s column).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SelKind {
    Uni,
    Bcast,
    Multi,
}

/// One self-table entry (the donor's Ipself): the address + its flags
/// (Runi / Rbcast / Rmulti per ipifcadd's family) + the link count (one
/// per lifc or membership). Shared broadcast and network entries survive
/// until the last link is removed.
struct SelfEntry {
    addr: [u8; 16],
    kind: SelKind,
    refs: u32,
}

struct FsState {
    /// The 1024-byte ndb buffer (Fs.ndb): free-form text, append at
    /// offset, NUL-terminated; `vers` bumps on every write.
    ndb: Vec<u8>,
    ndbvers: u32,
    /// The self-table (devip-owned; ipselftab's content).
    selftab: Vec<SelfEntry>,
    /// ipforme's accept-all flag (set by adding the null address —
    /// addselfcache's side effect; the DHCP leg's preconfig state).
    acceptall: bool,
}

static FS: Lock<FsState> = Lock::new(
    "devipfs",
    FsState { ndb: Vec::new(), ndbvers: 0, selftab: Vec::new(), acceptall: false },
);


// The self-table mutators/accessors (ipifc.rs's add/remove call these).

pub(crate) fn selftab_add(addr: [u8; 16], kind: SelKind) {
    let node = LockNode::new();
    let mut g = FS.lock(&node);
    if let Some(e) = g.selftab.iter_mut().find(|e| e.addr == addr) {
        e.refs += 1; // the donor's exists check (addselfcache) — the link count
        return;
    }
    if addr == IP_NOADDR || addr == v4prefix_of(&[0, 0, 0, 0]) {
        g.acceptall = true; // addselfcache's null-address side effect
    }
    g.selftab.push(SelfEntry { addr, kind, refs: 1 });
}

pub(crate) fn selftab_remove(addr: [u8; 16]) {
    let node = LockNode::new();
    let mut g = FS.lock(&node);
    // Decrement the implier count; the entry (and, for the null address,
    // the accept-all side effect) goes only with its LAST implier.
    if let Some(pos) = g.selftab.iter().position(|e| e.addr == addr) {
        if g.selftab[pos].refs > 1 {
            g.selftab[pos].refs -= 1;
            return;
        }
        g.selftab.remove(pos);
        if addr == IP_NOADDR || addr == v4prefix_of(&[0, 0, 0, 0]) {
            g.acceptall = false;
        }
    }
}

pub(crate) fn selftab_contains(addr: &[u8; 16]) -> bool {
    { let node = LockNode::new(); FS.lock(&node).selftab.iter().any(|e| &e.addr == addr) }
}

pub(crate) fn selftab_acceptall() -> bool {
    { let node = LockNode::new(); FS.lock(&node).acceptall }
}

// See `route` for route mutation, lookup and control.

// ---------------------------------------------------------------------------
// The IP address vocabulary (16-byte IPv6 form; v4 mapped under the
// 12-byte v4prefix — contract §1).  parse/format follow the donor's
// libip parseip/eipfmt shapes.
// ---------------------------------------------------------------------------

/// The v4-mapped prefix (00..00 ff ff).
const V4PREFIX: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];

/// IPnoaddr — all zeros.
pub(crate) const IP_NOADDR: [u8; 16] = [0; 16];

/// v4tov6: map a v4 dotted quad into the 16-byte form.
pub(crate) fn v4prefix_of(v4: &[u8; 4]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[..12].copy_from_slice(&V4PREFIX);
    out[12..16].copy_from_slice(v4);
    out
}

/// Is the 16-byte address v4-mapped?
pub(crate) fn is_v4(a: &[u8; 16]) -> bool {
    a[..12] == V4PREFIX
}

/// The v4 tail of a v4-mapped address (None for a real v6).
pub(crate) fn v4_of(a: &[u8; 16]) -> Option<[u8; 4]> {
    if is_v4(a) { Some([a[12], a[13], a[14], a[15]]) } else { None }
}

/// a & mask bytewise.
pub(crate) fn mask_ip(a: &[u8; 16], mask: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = a[i] & mask[i];
    }
    out
}

/// libc atol (strtol base 0's shape): leading space/tab, an optional
/// sign, then 0x/0X hex, a leading-zero octal form, or decimal.  This is
/// the donor's `atoi` — the ctl verbs (ttl/tos/ports/keepalive/mtu/ra6)
/// all reach it, so `0x40` and `010` mean what they mean in the C.
pub(crate) fn atol(s: &[u8]) -> i64 {
    let mut i = 0;
    while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'-' || s[i] == b'+') {
        neg = s[i] == b'-';
        i += 1;
        while i < s.len() && (s[i] == b' ' || s[i] == b'\t') {
            i += 1;
        }
    }
    let mut n: i64 = 0;
    let hex = i + 1 < s.len() && s[i] == b'0' && (s[i + 1] == b'x' || s[i + 1] == b'X');
    if hex {
        i += 2;
        while i < s.len() {
            let d = match s[i] {
                b'0'..=b'9' => s[i] - b'0',
                b'a'..=b'f' => s[i] - b'a' + 10,
                b'A'..=b'F' => s[i] - b'A' + 10,
                _ => break,
            };
            n = n.wrapping_mul(16).wrapping_add(i64::from(d));
            i += 1;
        }
    } else if i + 1 < s.len() && s[i] == b'0' {
        while i < s.len() && (b'0'..=b'7').contains(&s[i]) {
            n = n.wrapping_mul(8).wrapping_add(i64::from(s[i] - b'0'));
            i += 1;
        }
    } else {
        while i < s.len() && s[i].is_ascii_digit() {
            n = n.wrapping_mul(10).wrapping_add(i64::from(s[i] - b'0'));
            i += 1;
        }
    }
    if neg { n.wrapping_neg() } else { n }
}

/// The donor's atoi (libc's atol narrowed to the int callers store).
pub(crate) fn atoi(s: &[u8]) -> u32 {
    atol(s) as u32
}

/// A strict decimal IP component (parseip's v4 path validates the digits
/// before folding; libc atol's base prefixes do not apply there).
fn dec_component(s: &[u8]) -> u32 {
    let mut v: u32 = 0;
    for &b in s {
        v = v.saturating_mul(10).saturating_add(u32::from(b - b'0'));
    }
    v
}

/// parseip (libip): v4 dotted quad (1-4 components; a short form's last
/// component spans the remaining bytes — the classful shorthand) or v6
/// hex groups with one `::` compression.  None on malformed input (the
/// caller maps it to Ebadip).
pub(crate) fn parse_ip(s: &[u8]) -> Option<[u8; 16]> {
    if s.contains(&b':') {
        return parse_v6(s);
    }
    // v4: up to 4 dot-separated decimal components; <4 → the LAST
    // component's value spans the remaining bytes (inet_aton's shape).
    let mut parts: Vec<u32> = Vec::new();
    for comp in s.split(|&b| b == b'.') {
        if comp.is_empty() || comp.len() > 10 || !comp.iter().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(dec_component(comp));
    }
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut v4 = [0u8; 4];
    match parts.len() {
        4 => {
            for (i, &p) in parts.iter().enumerate() {
                if p > 255 {
                    return None;
                }
                v4[i] = p as u8;
            }
        }
        1 => {
            // a → the whole 32-bit number.
            v4 = parts[0].to_be_bytes();
        }
        n => {
            // a.b → a + (b as the remaining tail); a.b.c → a.b + c-tail.
            for (i, &p) in parts[..n - 1].iter().enumerate() {
                if p > 255 {
                    return None;
                }
                v4[i] = p as u8;
            }
            let tail_bytes = 4 - (n - 1);
            let tail = parts[n - 1];
            if tail_bytes < 4 && tail >= (1u32 << (tail_bytes * 8)) {
                return None;
            }
            let tb = tail.to_be_bytes();
            v4[4 - tail_bytes..4].copy_from_slice(&tb[4 - tail_bytes..4]);
        }
    }
    Some(v4prefix_of(&v4))
}

/// v6 parse: 8 hex groups with at most one `::` zero-compression.
fn parse_v6(s: &[u8]) -> Option<[u8; 16]> {
    let mut out = [0u8; 16];
    let mut groups: Vec<u16> = Vec::new();
    let mut tail: Option<Vec<u16>> = None;
    let mut cur: Option<u16> = None;
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b':' => {
                if i + 1 < s.len() && s[i + 1] == b':' {
                    // The compression point (one allowed).
                    if tail.is_some() {
                        return None;
                    }
                    if let Some(g) = cur.take() {
                        groups.push(g);
                    }
                    tail = Some(Vec::new());
                    i += 2;
                    continue;
                }
                if let Some(g) = cur.take() {
                    groups.push(g);
                } else {
                    // A lone ':' with no group before it (leading ':',
                    // doubled lone colons) is malformed.
                    return None;
                }
                i += 1;
            }
            b => {
                let d = (b as char).to_digit(16)?;
                cur = Some(cur.unwrap_or(0).checked_mul(16)?.checked_add(d as u16)?);
                i += 1;
            }
        }
    }
    if let Some(g) = cur.take() {
        groups.push(g);
    }
    match tail {
        None => {
            if groups.len() != 8 {
                return None;
            }
            for (i, &g) in groups.iter().enumerate() {
                out[2 * i] = (g >> 8) as u8;
                out[2 * i + 1] = (g & 0xff) as u8;
            }
        }
        Some(_) => {
            // Split the groups at the compression point: the parse above
            // pushed head groups before "::" and needs the tail separated.
            // We recorded the split at the FIRST "::" — but groups after
            // it landed in `groups` too.  Recompute: the head count is
            // unknown here, so parse again with an explicit split.
            return parse_v6_split(s);
        }
    }
    let _ = &mut out;
    Some(out)
}

/// The two-pass v6 parse for the compression form: split at the first
/// "::", parse head and tail group lists, zero-fill the middle.
fn parse_v6_split(s: &[u8]) -> Option<[u8; 16]> {
    let pos = {
        let mut found = None;
        let mut i = 0;
        while i + 1 < s.len() {
            if s[i] == b':' && s[i + 1] == b':' {
                found = Some(i);
                break;
            }
            i += 1;
        }
        found?
    };
    let head_s = &s[..pos];
    let tail_s = &s[pos + 2..];
    let parse_groups = |t: &[u8]| -> Option<Vec<u16>> {
        if t.is_empty() {
            return Some(Vec::new());
        }
        let mut out = Vec::new();
        for g in t.split(|&b| b == b':') {
            if g.is_empty() || g.len() > 4 || !g.iter().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let mut v: u16 = 0;
            for &b in g {
                v = v.checked_mul(16)?.checked_add((b as char).to_digit(16)? as u16)?;
            }
            out.push(v);
        }
        Some(out)
    };
    let head = parse_groups(head_s)?;
    let tail = parse_groups(tail_s)?;
    if head.len() + tail.len() > 8 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, &g) in head.iter().enumerate() {
        out[2 * i] = (g >> 8) as u8;
        out[2 * i + 1] = (g & 0xff) as u8;
    }
    let skip = 8 - tail.len();
    for (j, &g) in tail.iter().enumerate() {
        let idx = skip + j;
        out[2 * idx] = (g >> 8) as u8;
        out[2 * idx + 1] = (g & 0xff) as u8;
    }
    Some(out)
}

/// parseipmask (libip): a v4 dotted mask, a v6 mask, or a numeric
/// prefix length ("/120" forms) → the 16-byte mask.
pub(crate) fn parse_ipmask(s: &[u8]) -> Option<[u8; 16]> {
    // A leading '/' → a prefix length (v6 form); the donor's
    // parseipmask also accepts the dotted form.
    if s.first() == Some(&b'/') {
        // parseipmask clamps the numeric prefix: < 0 → 0, > 128 → 128.
        let n = atol(&s[1..]).clamp(0, 128) as usize;
        let mut out = [0u8; 16];
        for i in 0..n {
            out[i / 8] |= 0x80 >> (i % 8);
        }
        return Some(out);
    }
    if s.contains(&b':') {
        return parse_v6(s);
    }
    // The v4 dotted mask → v4-mapped form.
    parse_ip(s)
}

/// eipfmt's %I: v4-mapped prints dotted quad; IPnoaddr prints "::";
/// other v6 prints compressed hex groups.
pub(crate) fn format_ip(a: &[u8; 16]) -> Vec<u8> {
    if let Some(v) = v4_of(a) {
        let mut out = Vec::new();
        for (i, &b) in v.iter().enumerate() {
            if i > 0 {
                out.push(b'.');
            }
            out.extend_from_slice(&proto::dec(u64::from(b)));
        }
        return out;
    }
    if a == &IP_NOADDR {
        return b"::".to_vec();
    }
    // v6: 8 groups, longest zero run ≥ 2 compresses to "::".
    let mut groups = [0u16; 8];
    for i in 0..8 {
        groups[i] = (u16::from(a[2 * i]) << 8) | u16::from(a[2 * i + 1]);
    }
    let mut best_start = None;
    let mut best_len = 0;
    let mut i = 0;
    while i < 8 {
        if groups[i] == 0 {
            let mut j = i;
            while j < 8 && groups[j] == 0 {
                j += 1;
            }
            if j - i >= 2 && j - i > best_len {
                best_len = j - i;
                best_start = Some(i);
            }
            i = j;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    let mut first = true;
    // `::` supplies both separators. Do not add another before the next group.
    let mut after_compression = false;
    let mut i = 0;
    while i < 8 {
        if Some(i) == best_start {
            out.extend_from_slice(b"::");
            i += best_len;
            first = false;
            after_compression = true;
            continue;
        }
        if !first && !after_compression {
            out.push(b':');
        }
        after_compression = false;
        // lowercase hex, no leading zeros
        let mut hex = Vec::new();
        let mut g = groups[i];
        if g == 0 {
            hex.push(b'0');
        }
        while g > 0 {
            let d = (g & 0xf) as u8;
            hex.insert(0, if d < 10 { b'0' + d } else { b'a' + d - 10 });
            g >>= 4;
        }
        out.extend_from_slice(&hex);
        first = false;
        i += 1;
    }
    out
}

/// eipfmt's %M (the mask prints in the same dotted/hex form).
pub(crate) fn format_mask(m: &[u8; 16]) -> Vec<u8> {
    format_ip(m)
}

// ---------------------------------------------------------------------------
// attach + walk + open + close
// ---------------------------------------------------------------------------

/// First-attach marker, printed once.
static ATTACH_PRINTED: AtomicBool = AtomicBool::new(false);

/// attach(spec): the stack-number parse (devip.c's ipattach): empty =
/// stack 0; a decimal number otherwise (atoi shape — leading digits);
/// r9 implements one stack (contract §1), so any nonzero stack number
/// errors "bad specification" (the donor's `devno >= Nfs` arm with
/// r9's Nfs = 1).
pub fn attach(spec: &[u8]) -> Result<Chan> {
    let mut v: u64 = 0;
    for &b in spec {
        if !b.is_ascii_digit() {
            break; // atoi stops at the first non-digit
        }
        v = v.saturating_mul(10).saturating_add(u64::from(b - b'0'));
    }
    if v != 0 {
        return Err("bad specification");
    }
    if !ATTACH_PRINTED.swap(true, Ordering::Relaxed) {
        crate::println!("#I0: devip attached");
    }
    let mut c = Chan::new(DEV_IP, Qid { path: qid(0, 0, QTOPDIR), vers: 0, typ: QTDIR }, 0);
    c.path = b"#I0".to_vec();
    Ok(c)
}

/// A decimal name (the conv dirs), None on any non-digit.
fn parse_decimal(name: &[u8]) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let mut v: usize = 0;
    for &b in name {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(usize::from(b - b'0'))?;
    }
    Some(v)
}

/// Walk a single name component (ipgen's child lookup).
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("devip: walk of a non-directory");
    }
    if name.is_empty() || name.contains(&b'/') {
        return Err("devip: walk takes a single name component");
    }
    let path = c.qid.path;
    let (qid_path, typ) = match qtype(path) {
        QTOPDIR => {
            // A proto dir by name, or a top-level file.
            if let Some(p) = Proto::ALL.iter().find(|p| p.name() == name) {
                (qid(p.index(), 0, QPROTODIR), QTDIR)
            } else if let Some((_, tag, _)) = TOP_FILES.iter().find(|(n, _, _)| *n == name) {
                (qid(0, 0, *tag), QTFILE)
            } else {
                return Err("devip: name not found");
            }
        }
        QPROTODIR => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: name not found")?;
            if let Some((_, tag, _)) = PROTO_FILES.iter().find(|(n, _, _)| *n == name) {
                (qid(p.index(), 0, *tag), QTFILE)
            } else if let Some(id) = parse_decimal(name) {
                let alloc = conv::conv_allocated(p);
                if id >= conv::NCONV || !alloc[id] {
                    return Err("devip: name not found");
                }
                (qid(p.index(), id as u64, QCONVDIR), QTDIR)
            } else {
                return Err("devip: name not found");
            }
        }
        QCONVDIR => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: name not found")?;
            let id = qconv(path);
            let Some((_, tag)) = CONV_FILES.iter().find(|(n, _)| *n == name) else {
                return Err("devip: name not found");
            };
            // snoop is ipifc-only (devip.c:95-98's ip3gen arm).
            if *tag == QSNOOP && p != Proto::Ipifc {
                return Err("devip: name not found");
            }
            (qid(p.index(), id, *tag), QTFILE)
        }
        _ => return Err("devip: name not found"),
    };
    let mut nc = Chan::new(DEV_IP, Qid { path: qid_path, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Open a walked chan (ipopen): dirs OREAD-only; clone allocates a conv
/// and rewrites the qid to its ctl. ctl/data/err re-open that conv; listen requires the
/// Announced state and parks until an incoming call; the info files are
/// OREAD-only.  ndb's OWRITE|OTRUNC open zeroes the buffer first
/// (contract §2; eve or a bound net_admin principal).
/// `mode` is the FULL open mode (the namec DEV_IP arm passes it through
/// for the OTRUNC bit); access checks mask it themselves.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let path = c.qid.path;
    let access = mode & crate::dat::OMASK;
    if c.qid.typ == QTDIR {
        if access != OREAD {
            return Err("permission denied");
        }
        let mut nc = Chan::new(c.dev, c.qid, mode);
        nc.path = c.path.clone();
        return Ok(nc);
    }
    let mut new_qid = c.qid;
    match qtype(path) {
        QCLONE => {
            let p = Proto::from_index(qproto(path)).ok_or("no free devices")?;
            if !matches!(p, Proto::Icmp | Proto::Ipifc | Proto::Udp | Proto::Tcp | Proto::Icmp6) {
                return Err("no free devices");
            }
            let caller = crate::devperm::Caller::current();
            if p == Proto::Ipifc {
                crate::devperm::require_admin(&caller, "net_admin")?;
            } else {
                crate::devperm::require_capability_when_bound(&caller, "net")?;
            }
            let id = conv::conv_alloc(p)?;
            new_qid = Qid { path: qid(p.index(), id as u64, QCTL), vers: 0, typ: QTFILE };
        }
        QCTL | QDATA | QERR => {
            let p = Proto::from_index(qproto(path)).ok_or("no free devices")?;
            conv::conv_open(p, qconv(path) as usize, mode)?;
        }
        QLISTEN => {
            let p = Proto::from_index(qproto(path)).ok_or("no free devices")?;
            let id = qconv(path) as usize;
            return listen_open(c, p, id, mode);
        }
        QLOCAL | QREMOTE | QSTATUS | QSTATS | QIPSELFTAB | QSNOOP => {
            if access != OREAD {
                return Err("permission denied");
            }
        }
        QNDB => {
            // ipopen tests the raw OWRITE|OTRUNC bits (OWRITE, or OEXEC's
            // 3, carries bit 0; ORDWR alone does not).
            if mode & crate::dat::OWRITE != 0 && mode & crate::dat::OTRUNC != 0 {
                crate::devperm::require_admin(
                    &crate::devperm::Caller::current(),
                    "net_admin",
                )?;
                let node = LockNode::new();
                let mut g = FS.lock(&node);
                g.ndb.clear();
                g.ndbvers += 1;
            }
        }
        _ => {
            // arp/iproute/log: the perms allow read+write (0664/0666).
        }
    }
    let mut nc = Chan::new(c.dev, new_qid, mode);
    nc.path = c.path.clone();
    Ok(nc)
}

/// The listen-file open (devip.c:445-495): requires state == Announced
/// ("not announced"); blocks until an incoming call lands; the returned
/// chan points at the NEW conv's ctl.  A hangup of the waiting conv
/// errors "listen hungup" (the donor's qisclosed(cv->rq) arm — r9's conv
/// `hangup` marker, set by tcp's close/hangup verbs on a listener).
/// udp's incoming calls queue in `incall` (the Fsnewcall drain); tcp's
/// live in the ACCEPT POOL (§12.3 — the pool IS the incall queue).
/// The listen holds the announcer for as long as it waits (Harvey
/// ipopen's `cv->inuse++` and closeconv on every exit), so a sibling's
/// close of the announcer's fds cannot reset it under the listen.
fn listen_open(c: &Chan, p: Proto, id: usize, mode: u32) -> Result<Chan> {
    // Drop unregisters the waiter on every exit, including errors.
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let caller = crate::devperm::Caller::current();
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let cv = &mut t.table_mut(p)[id];
        if let Some(owner) = &cv.owner {
            crate::devperm::check_open(&caller, owner, mode, false)?;
        } else if !caller.is_single_user() {
            return Err("permission denied");
        }
        if cv.state != conv::ConvState::Announced {
            return Err("not announced");
        }
        cv.inuse += 1;
    }
    let r = listen_wait(c, p, id, mode, &caller);
    conv::conv_close(p, id);
    r
}

fn listen_wait(c: &Chan, p: Proto, id: usize, mode: u32, caller: &crate::devperm::Caller) -> Result<Chan> {
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        // udp's Fsnewcall machine: drain the announced conv's socket
        // BEFORE checking the incall queue — a datagram that arrived
        // since the last drain spawns the incoming call here (contract
        // §6.2).  A no-op for the other protos.
        if p == Proto::Udp {
            proto::udp_rx_drain();
        }
        // tcp's accept pool: pop the oldest connected member (a SYN
        // landed — the member left Listen), materialize it as the new
        // conv, refill the pool.
        if p == Proto::Tcp
            && let Some(nc) = tcp_listen_pop(c, id, mode, caller)?
        {
            return Ok(nc);
        }
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            if let Some(nid) = t.table_mut(p)[id].incall.pop_front() {
                // The returned chan names the NEW conv's ctl: re-affirm
                // the accepting caller as its owner.
                let table = t.table_mut(p);
                table[nid].owner =
                    Some(crate::devperm::OwnerMeta::from_caller(caller, 0o660));
                let mut nc = Chan::new(
                    c.dev,
                    Qid { path: qid(p.index(), nid as u64, QCTL), vers: 0, typ: QTFILE },
                    mode,
                );
                nc.path = c.path.clone();
                return Ok(nc);
            }
            let table = t.table_mut(p);
            let cv = &mut table[id];
            // The hangup arm (donor: qisclosed(cv->rq) → "listen
            // hungup"): tcp's close/hangup verbs on a listener set the
            // marker; the state arm covers the rest.
            if cv.hangup.is_some() || cv.state != conv::ConvState::Announced {
                return Err("listen hungup");
            }
            // Register, drop, block (devpipe's wakeup-loss-free shape);
            // Fsnewcall (UDP) wakes via wake_conv; TCP pool
            // members wake via the waker bridge below.
            if hooks.is_none() {
                hooks = Some(stack::hooks()?);
            }
            if (hooks.unwrap().note_pending)() {
                return Err("interrupted");
            }
            let pid = (hooks.unwrap().current)();
            cv.waiters.register(pid);
            stack::register_net_waiter(pid);
            // tcp: arm EVERY pool member's recv waker on this pid — a
            // SYN absorbed by any member transitions its state, and
            // smoltcp's set_state fires the recv waker (socket/tcp.rs).
            // The slot is the announcing conv's own RX slot (it never
            // reads data itself, so no conflict with the data path).
            if p == Proto::Tcp && !cv.pools.is_empty() {
                let node = LockNode::new();
                let mut g = stack::STACK.lock(&node);
                for pool in &cv.pools {
                    let sel = pool.sel();
                    if let Some(core) = g.core_mut(sel) {
                        for &h in pool.members() {
                            TCP_RX_SLOTS[id].arm(pid, stack::conv_key(Proto::Tcp, id));
                            core.sockets
                                .get_mut::<smoltcp::socket::tcp::Socket>(h)
                                .register_recv_waker(&crate::devip_waker::waker_for(
                                    &TCP_RX_SLOTS[id],
                                ));
                        }
                    }
                }
            }
        }
        // An RX interrupt wakes the listener but does not process the SYN.
        // Drive after arming so handshake progress wakes this pid even when
        // no other file operation is driving ingress.
        stack::drive_stack();
        // And the pop again AFTER the arming (proto.rs's THE BLOCK SHAPE):
        // a handshake another CPU's drive completed between the pop at
        // the loop's top and the arming fired no waker of ours — the pool
        // holds it, and nothing would say so.  Only tcp has a pool: a udp
        // listen that parks must not read the tcp table's slot.
        if p == Proto::Tcp
            && let Some(nc) = tcp_listen_pop(c, id, mode, caller)?
        {
            return Ok(nc);
        }
        (hooks.unwrap().block)();
    }
}

/// The tcp listen open's pop leg (contract §12.3): the OLDEST pool member
/// that left Listen materializes as the NEW conv around its socket (the
/// returned chan names the new conv's ctl); the pool refills.  None when
/// no member has left Listen (the caller parks).  The hangup marker lands
/// here too (a wake → re-probe sees it before touching the pool).
fn tcp_listen_pop(
    c: &Chan,
    id: usize,
    mode: u32,
    caller: &crate::devperm::Caller,
) -> Result<Option<Chan>> {
    let popped = {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let cv = &mut t.table_mut(Proto::Tcp)[id];
        if cv.hangup.is_some() || cv.state != conv::ConvState::Announced {
            return Err("listen hungup");
        }
        cv.pools
            .iter_mut()
            .find_map(|pool| pool.take_connected().map(|h| (pool.sel(), h)))
    };
    let Some((sel, h)) = popped else { return Ok(None) };
    // The member's bound quad + handshake progress (read-only stack visit).
    let (raddr, rport, laddr, lport, established) = {
        let node = LockNode::new();
        let g = stack::STACK.lock(&node);
        let Some(core) = g.core_ref(sel) else {
            return Err("devip: no bound medium");
        };
        let s = core.sockets.get::<smoltcp::socket::tcp::Socket>(h);
        let re = s.remote_endpoint().ok_or("devip: listen pop without a peer")?;
        let le = s.local_endpoint().ok_or("devip: listen pop without a local endpoint")?;
        // The handshake over, whatever the caller has done since (a
        // caller that closed at once leaves CloseWait — still a
        // connection that was established; the connect's wait's rule).
        let established = proto::tcp_handshake_over(s.state());
        let ip16 = crate::devip::proto::ip16;
        (ip16(&re.addr), re.port, ip16(&le.addr), le.port, established)
    };
    let nid = {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        let Some(nid) = conv::fs_new_call_tcp(&mut t, id, sel, h, raddr, rport, laddr, lport) else {
            // Table full: abort the incoming call and drop the member
            // (the donor drops on a full incall); the listen errors
            // Enodev (the clone-exhaustion string, contract §3).
            let node = LockNode::new();
            let mut g = stack::STACK.lock(&node);
            if let Some(core) = g.core_mut(sel) {
                core.sockets.get_mut::<smoltcp::socket::tcp::Socket>(h).abort();
                core.sockets.remove(h);
            }
            return Err("no free devices");
        };
        t.table_mut(Proto::Tcp)[nid].owner =
            Some(crate::devperm::OwnerMeta::from_caller(caller, 0o660));
        proto::tcp_note_passive_open(&mut t, nid, established);
        nid
    };
    netlog::netlog_dbg!(netlog::LOG_TCP, "devip: tcp {id} accepted a call as conv {nid}");
    // Refill the pool (the pop consumed a member).
    {
        let node = LockNode::new();
        let mut t = conv::TABLES.lock(&node);
        for pool in t.table_mut(Proto::Tcp)[id].pools.iter_mut() {
            pool.refill()?;
        }
    }
    let mut nc = Chan::new(
        c.dev,
        Qid { path: qid(Proto::Tcp.index(), nid as u64, QCTL), vers: 0, typ: QTFILE },
        mode,
    );
    nc.path = c.path.clone();
    Ok(Some(nc))
}

/// dat.rs Chan::dup's DEV_IP arm (the devether precedent): an open
/// conv-file chan's value copy bumps the conv's open count.
pub(crate) fn ref_open(qid_path: u64) {
    if matches!(qtype(qid_path), QCTL | QDATA | QERR) {
        let p = match Proto::from_index(qproto(qid_path)) {
            Some(p) => p,
            None => return,
        };
        conv::conv_ref(p, qconv(qid_path) as usize);
    }
}

/// The close dispatch's DEV_IP arm (namec::close_chan, COPEN-gated by
/// the caller): ipclose's shape — conv files run closeconv.
pub fn close(c: &Chan) {
    if c.qid.typ == QTDIR {
        return;
    }
    if matches!(qtype(c.qid.path), QCTL | QDATA | QERR) {
        let Some(p) = Proto::from_index(qproto(c.qid.path)) else { return };
        conv::conv_close(p, qconv(c.qid.path) as usize);
    }
}

// ---------------------------------------------------------------------------
// stat + directory listings (the stat(5) wire, FOUR strings per record —
// libc's statcheck walks four; convM2D.c)
// ---------------------------------------------------------------------------

/// The stat owner for a qid: the donor's devdir fills uid = muid = the
/// entry's owner (network for the stack's own files, the Conv owner for
/// a live conv) and gid = the hostowner.
fn stat_owner_uid(qid_path: u64) -> Vec<u8> {
    match qtype(qid_path) {
        QCONVDIR | QCTL | QDATA | QERR | QLISTEN | QLOCAL | QREMOTE | QSTATUS | QSNOOP => {
            let Some(p) = Proto::from_index(qproto(qid_path)) else {
                return b"network".to_vec();
            };
            let id = qconv(qid_path) as usize;
            if id >= conv::NCONV {
                return b"network".to_vec();
            }
            let node = LockNode::new();
            let t = conv::TABLES.lock(&node);
            let c = &t.table(p)[id];
            if c.inuse > 0
                && let Some(owner) = &c.owner
            {
                owner.user.clone()
            } else {
                b"network".to_vec()
            }
        }
        _ => b"network".to_vec(),
    }
}

/// The exact stat record size for `name` at `qid_path` (the listing
/// buffer's reservation).
fn stat_record_need(name: &[u8], qid_path: u64) -> usize {
    let owner = stat_owner_uid(qid_path);
    let gid = crate::devcons::hostowner();
    41 + (2 + name.len()) + (2 + owner.len()) + (2 + gid.len()) + (2 + owner.len())
}

/// One stat(5) wire record (the devcons/devether shape; uid = muid = the
/// entry's owner, gid = the hostowner).  Returns the byte count (the
/// convD2M contract).
fn write_stat_record(sb: &mut [u8], name: &[u8], qid_path: u64, vers: u32, typ: u8, mode: u32, length: u64) -> Result<u64> {
    let owner = stat_owner_uid(qid_path);
    let gid = crate::devcons::hostowner();
    let need = 41 + (2 + name.len()) + (2 + owner.len()) + (2 + gid.len()) + (2 + owner.len());
    if sb.len() < need {
        return Err("devip: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0); // type: unused this era
    w.u32(DEV_IP as u32);
    w.u8(typ);
    w.u32(vers);
    w.u64(qid_path);
    w.u32(mode);
    w.u32(0); // atime
    w.u32(0); // mtime
    w.u64(length);
    w.string(name);
    w.string(&owner); // uid
    w.string(&gid); // gid — devdir's eve
    w.string(&owner); // muid — the fourth string statcheck walks
    Ok(w.finish())
}

/// The mode/length for one conv file: the conv's perm (0660) on
/// ctl/data/err/listen, 0444 on local/remote/status; live queue lengths
/// on data/err per ip3gen.
fn conv_file_mode(p: Proto, id: usize, tag: u64) -> (u32, u64) {
    let node = LockNode::new();
    let t = conv::TABLES.lock(&node);
    let c = &t.table(p)[id];
    match tag {
        QCTL | QLISTEN => (c.perm, 0),
        QDATA => {
            // ip3gen's live qlen(c->rq): the conv's receive queue.  A
            // spawned udp conv's queue is devip-side (dataq); a direct
            // udp conv's is its socket (headers mode included).
            let mut n: u64 = 0;
            let direct = p != Proto::Udp || c.announcer.is_none() || c.headers == 7;
            if direct {
                let node = LockNode::new();
                let g = stack::STACK.lock(&node);
                for (sel, h) in c.sockets() {
                    if let Some(core) = g.core_ref(sel) {
                        n += match p {
                            Proto::Icmp | Proto::Icmp6 => {
                                core.sockets.get::<smoltcp::socket::icmp::Socket>(h).recv_queue() as u64
                            }
                            Proto::Tcp => core.sockets.get::<smoltcp::socket::tcp::Socket>(h).recv_queue() as u64,
                            Proto::Udp => core.sockets.get::<smoltcp::socket::udp::Socket>(h).recv_queue() as u64,
                            Proto::Ipifc => 0,
                        };
                    }
                }
            }
            if p == Proto::Udp {
                n += c.dataq.iter().map(|m| m.len() as u64).sum::<u64>();
            }
            (c.perm, n)
        }
        // qlen(c->eq) is bytes, not the message count.
        QERR => (c.perm, c.errq.iter().map(|m| m.len() as u64).sum()),
        QSNOOP => (0o400, 0),
        _ => (0o444, 0),
    }
}

/// The record for one qid (the listing builder's and stat's shared
/// core).  `name` is the leaf name.
fn record_for(sb: &mut [u8], name: &[u8], qid_path: u64, typ: u8) -> Result<u64> {
    let (mode, length, vers) = if typ == QTDIR {
        (0x8000_0000 | 0o555, 0, 0)
    } else {
        match qtype(qid_path) {
            QCLONE => (0o666, 0, 0),
            QSTATS => (0o444, 0, 0),
            // ip1gen leaves arp's length 0 (only ndb carries a live
            // strlen); the table content is the read's business.
            QARP => (0o664, 0, 0),
            QNDB => {
                let node = LockNode::new();
                let g = FS.lock(&node);
                (0o666, g.ndb.len() as u64, g.ndbvers)
            }
            QIPROUTE => (0o664, 0, 0),
            QIPSELFTAB => (0o444, 0, 0),
            QLOG => (0o666, 0, 0),
            QCTL | QDATA | QERR | QLISTEN | QLOCAL | QREMOTE | QSTATUS | QSNOOP => {
                let p = Proto::from_index(qproto(qid_path)).ok_or("devip: stat of unknown file")?;
                let (m, l) = conv_file_mode(p, qconv(qid_path) as usize, qtype(qid_path));
                (m, l, 0)
            }
            _ => return Err("devip: stat of unknown file"),
        }
    };
    write_stat_record(sb, name, qid_path, vers, typ, mode, length)
}

/// stat of a devip chan (sys_stat/sys_fstat's dispatch leg).
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let path = c.qid.path;
    if qtype(path) == QTOPDIR {
        return write_stat_record(sb, b"#I0", path, 0, QTDIR, 0x8000_0000 | 0o555, 0);
    }
    match qtype(path) {
        QPROTODIR => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: stat of unknown file")?;
            record_for(sb, p.name(), path, QTDIR)
        }
        QCONVDIR => {
            let id = qconv(path);
            let mut name = Vec::new();
            let mut v = id;
            if v == 0 {
                name.push(b'0');
            }
            while v > 0 {
                name.insert(0, b'0' + (v % 10) as u8);
                v /= 10;
            }
            record_for(sb, &name, path, QTDIR)
        }
        _ => {
            let name = c.path.rsplit(|&b| b == b'/').next().unwrap_or(b"").to_vec();
            record_for(sb, &name, path, QTFILE)
        }
    }
}

/// The directory listing (devdirread's shape): rebuilt per call from
/// the live tables; the streaming-offset convention (read_str windows
/// it).  Order per ipgen: proto dirs first, then the top files; within
/// a proto dir, the allocated conv dirs then clone/stats.
fn dir_listing(c: &Chan) -> Result<Vec<u8>> {
    let mut listing = Vec::new();
    macro_rules! emit {
        ($name:expr, $qid:expr, $typ:expr) => {{
            let name: &[u8] = $name;
            let start = listing.len();
            listing.resize(start + stat_record_need(name, $qid), 0);
            record_for(&mut listing[start..], name, $qid, $typ)?;
        }};
    }
    match qtype(c.qid.path) {
        QTOPDIR => {
            for p in Proto::ALL {
                emit!(p.name(), qid(p.index(), 0, QPROTODIR), QTDIR);
            }
            for (name, tag, _) in TOP_FILES {
                emit!(name, qid(0, 0, tag), QTFILE);
            }
        }
        QPROTODIR => {
            let p = Proto::from_index(qproto(c.qid.path)).ok_or("devip: read of a non-directory")?;
            let alloc = conv::conv_allocated(p);
            for (id, present) in alloc.iter().enumerate() {
                if !present {
                    continue;
                }
                let mut name = Vec::new();
                let mut v = id;
                if v == 0 {
                    name.push(b'0');
                }
                while v > 0 {
                    name.insert(0, b'0' + (v % 10) as u8);
                    v /= 10;
                }
                emit!(&name, qid(p.index(), id as u64, QCONVDIR), QTDIR);
            }
            for (name, tag, _) in PROTO_FILES {
                emit!(name, qid(p.index(), 0, tag), QTFILE);
            }
        }
        QCONVDIR => {
            let p = Proto::from_index(qproto(c.qid.path)).ok_or("devip: read of a non-directory")?;
            let id = qconv(c.qid.path);
            for (name, tag) in CONV_FILES {
                if tag == QSNOOP && p != Proto::Ipifc {
                    continue; // ipifc-only (devip.c:95-98)
                }
                emit!(name, qid(p.index(), id, tag), QTFILE);
            }
        }
        _ => return Err("devip: read of a non-directory"),
    }
    Ok(listing)
}

// ---------------------------------------------------------------------------
// read
// ---------------------------------------------------------------------------

/// readstr's window onto a content byte string (9k dev.c): offset
/// semantics, u64::MAX = the streaming chan offset.
fn read_str(c: &mut Chan, buf: &mut [u8], offset: u64, content: &[u8]) -> u64 {
    let off = if offset == u64::MAX { c.offset } else { offset };
    let start = (off as usize).min(content.len());
    let avail = &content[start..];
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    if offset == u64::MAX {
        c.offset += n as u64;
    }
    n as u64
}

/// Read from a devip chan (ipread): dirs serve the stat-wire listing;
/// the top files serve their table content; ctl returns the conv number
/// (plain decimal, the donor's "%lud" — NOT readnum's padded shape);
/// local/remote/status serve the proto's content; data/err block per
/// the proto's Qmsg semantics.
/// The timed twin of [`read`]: a TCP data read returns
/// `connection timed out` once `timeout_ms` passes; `0` blocks normally.
pub fn read_deadline(c: &mut Chan, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
    if timeout_ms == 0 || c.qid.typ == QTDIR {
        return read(c, buf, u64::MAX);
    }
    let path = c.qid.path;
    if qtype(path) == QDATA
        && let Some(Proto::Tcp) = Proto::from_index(qproto(path))
    {
        return proto::tcp_read_data_deadline(qconv(path) as usize, buf, timeout_ms);
    }
    read(c, buf, u64::MAX)
}

/// Non-blocking or deadline-bounded read of one UDP datagram.  Returns
/// `Ok(None)` when `timeout_ms` expires without a datagram.
pub(crate) fn udp_read_deadline(
    c: &mut Chan,
    buf: &mut [u8],
    timeout_ms: u64,
) -> Result<Option<u64>> {
    let path = c.qid.path;
    if c.qid.typ == QTDIR || qtype(path) != QDATA
        || Proto::from_index(qproto(path)) != Some(Proto::Udp)
    {
        return Err("devip: not a udp data channel");
    }
    let id = qconv(path) as usize;
    let start = crate::clock::now_ms();
    loop {
        stack::drive_stack();
        if let Some(n) = proto::udp_try_recv(id, buf)? {
            return Ok(Some(n));
        }
        if timeout_ms == 0 {
            return read(c, buf, u64::MAX).map(Some);
        }
        if crate::clock::now_ms().saturating_sub(start) >= timeout_ms {
            return Ok(None);
        }
        #[cfg(test)]
        std::thread::sleep(std::time::Duration::from_millis(1));
        #[cfg(not(test))]
        {
            let _ = crate::kproc::sleep_ms(1);
        }
    }
}

pub(crate) fn local_source_for_route(raddr: &[u8; 16], route_id: usize) -> [u8; 16] {
    ipifc::local_source_for_route(raddr, route_id)
}

/// Send a one-shot ARP request from `local` for `target` on the interface
/// owning `local` (IPv4 Ethernet only; other families/loopback are no-ops).
pub(crate) fn probe_arp(local: &[u8; 16], target: &[u8; 16]) -> Result<()> {
    let (Some(src), Some(dst)) = (v4_of(local), v4_of(target)) else {
        return Ok(());
    };
    let Some(sel) = ipifc::core_for_local(local) else { return Ok(()) };
    if sel.ifindex().is_none() {
        return Ok(());
    }
    let node = LockNode::new();
    let mut g = stack::STACK.lock(&node);
    if let Some(core) = g.core_mut(sel) {
        core.dev.send_arp_request(src, dst);
    }
    drop(g);
    stack::drive_stack();
    Ok(())
}

/// Whether the neighbor view has resolved `target` (IPv4 ARP).
pub(crate) fn arp_resolved(target: &[u8; 16]) -> bool {
    if v4_of(target).is_none() {
        return true;
    }
    arp::is_resolved(target)
}

pub(crate) fn is_tcp_data(c: &Chan) -> bool {
    let path = c.qid.path;
    c.dev == DEV_IP && c.qid.typ != QTDIR && qtype(path) == QDATA
        && matches!(Proto::from_index(qproto(path)), Some(Proto::Tcp))
}

pub(crate) fn readv_deadline(c: &Chan, bufs: &mut [&mut [u8]], timeout_ms: u64) -> Result<u64> {
    if !is_tcp_data(c) {
        return Err("devip: readv requires TCP data");
    }
    proto::tcp_readv_deadline(qconv(c.qid.path) as usize, bufs, timeout_ms)
}

pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let path = c.qid.path;
    if c.qid.typ == QTDIR {
        let listing = dir_listing(c)?;
        return Ok(read_str(c, buf, offset, &listing));
    }
    match qtype(path) {
        QARP => arp::read(c, buf, offset),
        QNDB => {
            let content = { let node = LockNode::new(); FS.lock(&node).ndb.clone() };
            Ok(read_str(c, buf, offset, &content))
        }
        QIPROUTE => {
            let content = route::content();
            Ok(read_str(c, buf, offset, &content))
        }
        QIPSELFTAB => {
            let content = selftab_content();
            Ok(read_str(c, buf, offset, &content))
        }
        QLOG => netlog::read(buf),
        QCTL => {
            let content = conv::ctl_number_content(qconv(path) as usize);
            Ok(read_str(c, buf, offset, &content))
        }
        QLOCAL => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: read of unknown file")?;
            let id = qconv(path) as usize;
            let content = if p == Proto::Ipifc { ipifc::local(id) } else { proto::local_remote(p, id, true) };
            Ok(read_str(c, buf, offset, &content))
        }
        QREMOTE => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: read of unknown file")?;
            let content = proto::local_remote(p, qconv(path) as usize, false);
            Ok(read_str(c, buf, offset, &content))
        }
        QSTATUS => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: read of unknown file")?;
            let id = qconv(path) as usize;
            let content = if p == Proto::Ipifc { ipifc::status(id) } else { proto::status(p, id) };
            Ok(read_str(c, buf, offset, &content))
        }
        QDATA => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: read of unknown file")?;
            match p {
                Proto::Icmp => proto::icmp_read_data(qconv(path) as usize, buf),
                Proto::Udp => proto::udp_read_data(qconv(path) as usize, buf),
                Proto::Tcp => proto::tcp_read_data(qconv(path) as usize, buf),
                Proto::Icmp6 => proto::icmp6_read_data(qconv(path) as usize, buf),
                // A conv of another proto can never be open here (its
                // clone errored Enodev), so this arm is defensive.
                _ => Err("devip: no data on this proto this era"),
            }
        }
        QERR => err_read(c, buf, path),
        QSNOOP => {
            // Snoop uses the blocking error-queue read; there is no packet feed.
            err_read(c, buf, path)
        }
        QSTATS => {
            let p = Proto::from_index(qproto(path)).ok_or("devip: read of unknown file")?;
            let content = match p {
                Proto::Icmp => proto::icmp_stats(),
                Proto::Udp => proto::udp_stats(),
                Proto::Tcp => proto::tcp_stats(),
                Proto::Ipifc => ipifc_stats(),
                Proto::Icmp6 => proto::icmp6_stats(),
            };
            Ok(read_str(c, buf, offset, &content))
        }
        _ => Err("devip: read of unknown file"),
    }
}

/// The err-file read (the conv's error queue, Qmsg): one message per
/// read; blocks when empty (the donor's qread(c->eq)); EOF when the
/// conv was closed mid-read (the qclosed arm — closeconv wakes us).
fn err_read(_c: &mut Chan, buf: &mut [u8], path: u64) -> Result<u64> {
    // Drop unregisters the waiter on every exit, including errors.
    let _net_waiter = stack::NetWaiterScope::enter()?;
    let p = Proto::from_index(qproto(path)).ok_or("devip: read of unknown file")?;
    let id = qconv(path) as usize;
    let mut hooks: Option<stack::DevipHooks> = None;
    loop {
        {
            let node = LockNode::new();
            let mut t = conv::TABLES.lock(&node);
            let cv = &mut t.table_mut(p)[id];
            if let Some(msg) = cv.errq.pop_front() {
                let n = msg.len().min(buf.len());
                buf[..n].copy_from_slice(&msg[..n]);
                return Ok(n as u64);
            }
            if hooks.is_none() {
                hooks = Some(stack::hooks()?);
            }
            if (hooks.unwrap().note_pending)() {
                return Err("interrupted");
            }
            let pid = (hooks.unwrap().current)();
            cv.waiters.register(pid);
            stack::register_net_waiter(pid);
        }
        (hooks.unwrap().block)();
        // A wake re-checks (spurious discipline); closeconv's reset
        // empties the queue AND the last close wakes us — a woken
        // reader with an empty queue on a closed conv reads EOF.
        let node = LockNode::new();
        let t = conv::TABLES.lock(&node);
        let cv = &t.table(p)[id];
        if cv.errq.is_empty() && cv.inuse == 0 {
            return Ok(0);
        }
    }
}

// `netlog` owns the blocking line queue and the set/clear/only verbs.

// ---------------------------------------------------------------------------
// write
// ---------------------------------------------------------------------------

/// Write to a devip chan (ipwrite): ctl takes the verb dispatch (the
/// 64-byte cmdbuf bound lives in proto::ctl_write); data is the proto's
/// write path; ndb appends at offset; arp/iproute/log take their
/// contract verbs; everything else is read-only (Eperm).
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    let path = c.qid.path;
    match qtype(path) {
        QCTL => {
            let p = Proto::from_index(qproto(path)).ok_or("permission denied")?;
            if p == Proto::Ipifc {
                crate::devperm::require_admin(
                    &crate::devperm::Caller::current(),
                    "net_admin",
                )?;
            }
            proto::ctl_write(p, qconv(path) as usize, buf)
        }
        QDATA => {
            let p = Proto::from_index(qproto(path)).ok_or("permission denied")?;
            match p {
                Proto::Icmp => proto::icmp_write_data(qconv(path) as usize, buf),
                Proto::Udp => proto::udp_write_data(qconv(path) as usize, buf),
                Proto::Tcp => proto::tcp_write_data(qconv(path) as usize, buf),
                Proto::Icmp6 => proto::icmp6_write_data(qconv(path) as usize, buf),
                _ => Err("devip: no data on this proto this era"),
            }
        }
        QNDB => {
            crate::devperm::require_admin(&crate::devperm::Caller::current(), "net_admin")?;
            ndb_write(c, buf, offset)
        }
        QARP => arp::write(buf),
        QIPROUTE => {
            crate::devperm::require_admin(&crate::devperm::Caller::current(), "net_admin")?;
            route::ctl(buf)
        }
        QLOG => netlog::ctl(buf),
        _ => Err("permission denied"),
    }
}

// ---------------------------------------------------------------------------
// The top-level files' content + verbs.  The arp surface lives in arp.rs
// (90-byte lines, offset divisible by 90, flush/add/del, 256-entry LRU).
// ---------------------------------------------------------------------------

// `route` handles longest-match lookup, control and the smoltcp default-route mirror.

/// The ipselftab read (contract §2; ipifc.c:1028-1052):
/// `"%-44.44I %2.2d %4.4s\n"` per local address (addr, ifc use-count,
/// routetype flags — self entries carry no version bit, so the first
/// flag char is `6` per the source's else arm; contract §2 records the
/// `4` flag is never set).
fn selftab_content() -> Vec<u8> {
    let node = LockNode::new();
    let g = FS.lock(&node);
    let mut out = Vec::new();
    for e in &g.selftab {
        out.extend_from_slice(&pad_right(&format_ip(&e.addr), 44));
        out.push(b' ');
        // %2.2d — the number of links (lifcs/memberships) implying it.
        out.extend_from_slice(&pad_left(&proto::dec(u64::from(e.refs)), 2));
        out.push(b' ');
        // routetype(Runi|Rbcast|Rmulti): no Rv4 bit → '6', then u/b/m.
        let flags = [
            b'6',
            match e.kind {
                SelKind::Uni => b'u',
                SelKind::Bcast => b'b',
                SelKind::Multi => b'm',
            },
        ];
        out.extend_from_slice(&pad_right(&flags, 4));
        out.push(b'\n');
    }
    out
}

/// The ndb write (ndbwrite, devip.c:1429-1441): append at offset,
/// NUL-terminated, Eio past end; OWRITE|OTRUNC zeroes first (handled at
/// open).  vers bumps on every write.  The streaming offset
/// (u64::MAX = the chan's own offset, advanced) resolves like
/// read_str's.
fn ndb_write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    let n = buf.len();
    let node = LockNode::new();
    let mut g = FS.lock(&node);
    let off = if offset == u64::MAX { c.offset } else { offset };
    let off = off as usize;
    if off > g.ndb.len() {
        return Err("i/o error");
    }
    if off + n >= 1024 {
        return Err("i/o error");
    }
    // memmove at the offset then f->ndb[off+n] = 0: the write cuts any
    // tail past off+n and an embedded NUL cuts at itself (strlen is the
    // buffer's length here — reads and later writes follow the donor's
    // NUL-terminated string, never the stale bytes behind it).
    let mut next = g.ndb[..off].to_vec();
    next.extend_from_slice(buf);
    if let Some(z) = next.iter().position(|&b| b == 0) {
        next.truncate(z);
    }
    g.ndb = next;
    g.ndbvers += 1;
    if offset == u64::MAX {
        c.offset += n as u64;
    }
    Ok(n as u64)
}

/// The ipifc stats (contract §9.4 — the MIB II 19 tagged lines;
/// bridge-maintained per P-M: the counters increment at the bridge).
fn ipifc_stats() -> Vec<u8> {
    const NAMES: [&[u8]; 19] = [
        b"Forwarding",
        b"DefaultTTL",
        b"InReceives",
        b"InHdrErrors",
        b"InAddrErrors",
        b"ForwDatagrams",
        b"InUnknownProtos",
        b"InDiscards",
        b"InDelivers",
        b"OutRequests",
        b"OutDiscards",
        b"OutNoRoutes",
        b"ReasmTimeout",
        b"ReasmReqds",
        b"ReasmOKs",
        b"ReasmFails",
        b"FragOKs",
        b"FragFails",
        b"FragCreates",
    ];
    let mut out = Vec::new();
    for name in NAMES {
        out.extend_from_slice(name);
        out.extend_from_slice(b": ");
        out.extend_from_slice(&proto::dec(ipstat_count(name)));
        out.push(b'\n');
    }
    out
}

/// Only DefaultTTL is nonzero here. Per-interface counters live in status.
fn ipstat_count(name: &[u8]) -> u64 {
    match name {
        b"Forwarding" => 0,
        b"DefaultTTL" => conv::MAX_TTL as u64,
        _ => 0,
    }
}

/// The per-conv wake-slot arrays for the icmp data paths (the waker
/// bridge's never-outlives-the-conv invariant made mechanical — the
/// slots are statics beside the conv table).
pub(crate) static ICMP_RX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];
pub(crate) static ICMP_TX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];

/// The udp data paths' wake-slot arrays (same invariant).  A spawned
/// conv's read arms the slot on its ANNOUNCER's socket (its datagrams
/// arrive there); the slot is still the spawned conv's own.
pub(crate) static UDP_RX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];
pub(crate) static UDP_TX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];

/// The tcp data paths' wake-slot arrays (same invariant).  For an
/// ANNOUNCED conv the RX slot doubles as the accept pool's wake slot —
/// the parked listen open arms every pool member's recv waker on it (the
/// announcing conv never reads data itself, so no conflict).
pub(crate) static TCP_RX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];
pub(crate) static TCP_TX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];

/// The ICMPv6 data paths' wake-slot arrays.
pub(crate) static ICMP6_RX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];
pub(crate) static ICMP6_TX_SLOTS: [crate::devip_waker::WakeSlot; conv::NCONV] =
    [const { crate::devip_waker::WakeSlot::new() }; conv::NCONV];

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

/// Right-pad to `width` (arp.rs's 90-byte line builder + the status
/// lines share it — pub(crate) for the submodules).
pub(crate) fn pad_right(s: &[u8], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&s[..s.len().min(width)]);
    while out.len() < width {
        out.push(b' ');
    }
    out
}

fn pad_left(s: &[u8], width: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while out.len() + s.len() < width {
        out.push(b' ');
    }
    out.extend_from_slice(s);
    out
}

/// Lowercase hex byte pair (arp.rs's MAC field builder shares it).
pub(crate) fn hex2(b: u8) -> [u8; 2] {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    [HEX[(b >> 4) as usize], HEX[(b & 0xf) as usize]]
}
