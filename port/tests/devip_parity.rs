//! Phase 10 (KDEV-03) host parity suite for `#I` devip: the `/net` tree,
//! the stat(5) wire, the five protocol trees, and the top-level files,
//! asserted against Harvey's C at the flake-pinned revision
//! `c697666ba` (`sys/src/9/ip/{devip,ipifc,tcp,udp,icmp,icmp6,arp,
//! iproute}.c`).  The binary is one test process: devip's tables, the
//! medium registry and the seam hooks are process-global, so every test
//! serializes on `SERIAL`.
//!
//! The tests exercise the PUBLIC file surface (`attach`/`walk`/`open`/
//! `read`/`write`/`stat`), not crate internals: a parity claim that only
//! held for a private helper would not be a file-surface claim.  The
//! loopback venue is the real `LoopbackDev` stack the guest uses; the
//! stub block hook panics after a bounded number of parks so a missing
//! packet is a loud test failure, never a wedged suite.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, Once};

use port::dat::{Chan, ORDWR, OREAD, OTRUNC, OWRITE};
use port::devip;
use port::devip::stack::{self, DevipHooks};

// ---------------------------------------------------------------------------
// Serialization + the seam hooks (the block hook is a bounded park)
// ---------------------------------------------------------------------------

static SERIAL: Mutex<()> = Mutex::new(());
static HOOKS: Once = Once::new();
static PARKS: AtomicU64 = AtomicU64::new(0);

fn stub_pid() -> u64 {
    4242
}

fn stub_block() {
    let n = PARKS.fetch_add(1, Ordering::Relaxed);
    assert!(n < 64, "devip parity pin: parked waiting for something that never arrived");
}

fn stub_block_timeout(ms: u64) {
    assert!(ms > 0);
    stub_block();
}

fn stub_wake(_pids: &[u64]) {}

fn stub_note_pending() -> bool {
    false
}

fn stub_clock() -> u64 {
    0
}

fn install_hooks() {
    HOOKS.call_once(|| {
        stack::set_clock(stub_clock);
        stack::set_hooks(DevipHooks {
            current: stub_pid,
            block: stub_block,
            block_timeout: stub_block_timeout,
            wake: stub_wake,
            note_pending: stub_note_pending,
        });
    });
}

fn serial() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    install_hooks();
    PARKS.store(0, Ordering::Relaxed);
    guard
}

// ---------------------------------------------------------------------------
// The file-surface helpers
// ---------------------------------------------------------------------------

fn attach() -> Chan {
    devip::attach(b"").expect("devip parity: attach")
}

fn walk(c: &Chan, name: &[u8]) -> Chan {
    devip::walk(c, name).expect("devip parity: walk")
}

fn open(c: &Chan, mode: u32) -> Chan {
    devip::open(c, mode).expect("devip parity: open")
}

fn read_all(c: &mut Chan) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let mut buf = [0u8; 4096];
        let n = devip::read(c, &mut buf, u64::MAX).expect("devip parity: read") as usize;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    out
}

fn read_once(c: &mut Chan, buf: &mut [u8]) -> usize {
    devip::read(c, buf, u64::MAX).expect("devip parity: read once") as usize
}

fn ctl_write(c: &mut Chan, s: &[u8]) -> port::Result<u64> {
    devip::write(c, s, 0)
}

struct Conv {
    dir: Chan,
    ctl: Chan,
    id: usize,
}

impl Conv {
    fn conv_dir(&self) -> Chan {
        walk(&self.dir, self.id.to_string().as_bytes())
    }

    fn file(&self, name: &[u8]) -> Chan {
        walk(&self.conv_dir(), name)
    }

    fn stat_file(&self, name: &[u8]) -> Stat {
        stat_of(&self.file(name))
    }

    fn read_info(&self, name: &[u8]) -> Vec<u8> {
        let mut c = open(&self.file(name), OREAD);
        read_all(&mut c)
    }

    fn close(self) {
        devip::close(&self.ctl);
    }
}

fn clone_conv(proto: &[u8]) -> Conv {
    let root = attach();
    let dir = walk(&root, proto);
    let clone = walk(&dir, b"clone");
    let mut ctl = open(&clone, ORDWR);
    let mut buf = [0u8; 32];
    let n = read_once(&mut ctl, &mut buf);
    let id: usize = std::str::from_utf8(&buf[..n])
        .expect("devip parity: ctl number is text")
        .parse()
        .expect("devip parity: ctl number is decimal");
    Conv { dir, ctl, id }
}

// ---------------------------------------------------------------------------
// The stat(5) wire parser (convD2M's layout: size, type, dev, qid, mode,
// atime, mtime, length, name, uid, gid, muid)
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct Stat {
    r#type: u16,
    dev: u32,
    qtyp: u8,
    vers: u32,
    qpath: u64,
    mode: u32,
    length: u64,
    name: String,
    uid: String,
    gid: String,
    muid: String,
}

fn u16le(b: &[u8], p: usize) -> u16 {
    u16::from_le_bytes([b[p], b[p + 1]])
}

fn u32le(b: &[u8], p: usize) -> u32 {
    u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]])
}

fn u64le(b: &[u8], p: usize) -> u64 {
    u64::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3], b[p + 4], b[p + 5], b[p + 6], b[p + 7]])
}

fn take_string<'a>(b: &'a [u8], p: &mut usize) -> &'a [u8] {
    let n = u16le(b, *p) as usize;
    *p += 2;
    let s = &b[*p..*p + n];
    *p += n;
    s
}

/// Parse one record at the buffer's start; returns (record, bytes used).
fn parse_stat(b: &[u8]) -> (Stat, usize) {
    assert!(b.len() >= 41, "devip parity: a stat record is at least 41 bytes");
    let size = u16le(b, 0) as usize;
    let total = 2 + size;
    assert!(b.len() >= total, "devip parity: the record's size field fits the buffer");
    let r#type = u16le(b, 2);
    let dev = u32le(b, 4);
    let qtyp = b[8];
    let vers = u32le(b, 9);
    let qpath = u64le(b, 13);
    let mode = u32le(b, 21);
    let _atime = u32le(b, 25);
    let _mtime = u32le(b, 29);
    let length = u64le(b, 33);
    let mut p = 41;
    let name = String::from_utf8_lossy(take_string(b, &mut p)).into_owned();
    let uid = String::from_utf8_lossy(take_string(b, &mut p)).into_owned();
    let gid = String::from_utf8_lossy(take_string(b, &mut p)).into_owned();
    let muid = String::from_utf8_lossy(take_string(b, &mut p)).into_owned();
    assert_eq!(p, total, "devip parity: the record ends exactly after its four strings");
    (
        Stat { r#type, dev, qtyp, vers, qpath, mode, length, name, uid, gid, muid },
        total,
    )
}

fn stat_of(c: &Chan) -> Stat {
    let mut sb = [0u8; 512];
    let n = devip::stat(c, &mut sb).expect("devip parity: stat") as usize;
    let (s, used) = parse_stat(&sb[..n]);
    assert_eq!(used, n, "devip parity: stat's byte count matches the record");
    s
}

fn parse_listing(buf: &[u8]) -> Vec<Stat> {
    let mut out = Vec::new();
    let mut p = 0;
    while p < buf.len() {
        let (s, used) = parse_stat(&buf[p..]);
        p += used;
        out.push(s);
    }
    assert_eq!(p, buf.len(), "devip parity: the listing is whole records");
    out
}

/// Route lines as whitespace fields; the donor's columns are asserted
/// through the fixed suffix where alignment matters.
fn route_lines(text: &str) -> Vec<Vec<&str>> {
    text.lines().map(|l| l.split_whitespace().collect()).collect()
}

fn stats_map(text: &str) -> HashMap<String, u64> {
    let mut m = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(": ") {
            m.insert(k.to_string(), v.parse().expect("devip parity: a stats count"));
        }
    }
    m
}

/// Selftab lines: address, use count, flags.
fn selftab_lines(text: &str) -> Vec<(String, usize, String)> {
    text.lines()
        .filter(|l| !l.is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            assert_eq!(f.len(), 3, "devip parity: selftab line fields: {l:?}");
            (f[0].to_string(), f[1].parse().expect("devip parity: use count"), f[2].to_string())
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The shared loopback binding (one medium per process)
// ---------------------------------------------------------------------------

struct Loopback {
    dir: Chan,
    ctl: Chan,
    id: usize,
    /// Ten ipifc convs held open so the binding's slot index is
    /// multi-digit (the donor names the device "loopback<conv id>";
    /// conv_alloc reuses the first free slot, so closed dummies would
    /// not move it).
    _dummies: Vec<Chan>,
}

static LOOPBACK: Mutex<Option<Loopback>> = Mutex::new(None);

fn with_loopback<R>(f: impl FnOnce(&mut Loopback) -> R) -> R {
    let mut guard = LOOPBACK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.is_none() {
        let mut dummies = Vec::new();
        for _ in 0..10 {
            let c = clone_conv(b"ipifc");
            dummies.push(c.ctl);
        }
        let mut lo = clone_conv(b"ipifc");
        ctl_write(&mut lo.ctl, b"bind loopback").expect("devip parity: bind loopback");
        *guard = Some(Loopback { dir: lo.dir, ctl: lo.ctl, id: lo.id, _dummies: dummies });
    }
    f(guard.as_mut().unwrap())
}

fn loopback_add(lo: &mut Loopback, addr: &[u8], mask: &[u8]) {
    let mut cmd = Vec::new();
    cmd.extend_from_slice(b"add ");
    cmd.extend_from_slice(addr);
    cmd.push(b' ');
    cmd.extend_from_slice(mask);
    ctl_write(&mut lo.ctl, &cmd).expect("devip parity: ipifc add");
}

fn loopback_remove(lo: &mut Loopback, addr: &[u8], mask: &[u8]) {
    let mut cmd = Vec::new();
    cmd.extend_from_slice(b"remove ");
    cmd.extend_from_slice(addr);
    cmd.push(b' ');
    cmd.extend_from_slice(mask);
    // A remove of an address another test already dropped is not a
    // failure of this test.
    let _ = ctl_write(&mut lo.ctl, &cmd);
}

// ---------------------------------------------------------------------------
// 1. The /net root tree and the stat(5) wire
// ---------------------------------------------------------------------------

#[test]
fn net_root_tree_and_stat_records_match_harvey() {
    let _serial = serial();
    let root = attach();

    // ipgen's order: the protocol dirs (registration order), then
    // ip1gen's top files (arp, ndb, iproute, ipselftab, log).
    let mut root_dir = open(&root, OREAD);
    let listing = parse_listing(&read_all(&mut root_dir));
    let names: Vec<&str> = listing.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        ["tcp", "udp", "ipifc", "icmp", "icmpv6", "arp", "ndb", "iproute", "ipselftab", "log"],
        "devip parity: the /net listing order (ipgen)"
    );
    for rec in &listing {
        let dir = rec.mode & 0x8000_0000 != 0;
        if matches!(rec.name.as_str(), "tcp" | "udp" | "ipifc" | "icmp" | "icmpv6") {
            assert!(dir, "devip parity: a protocol entry is a directory");
            assert_eq!(rec.mode & 0o7777, 0o555, "devip parity: proto dir perm 0555");
        } else {
            assert!(!dir, "devip parity: a top file is a file");
        }
        // devdir: uid = muid = owner ("network" for every top-level /
        // protocol entry), gid = eve ("glenda").
        assert_eq!(rec.uid, "network", "devip parity: {} uid is network", rec.name);
        assert_eq!(rec.gid, "glenda", "devip parity: {} gid is glenda", rec.name);
        assert_eq!(rec.muid, "network", "devip parity: {} muid is network", rec.name);
    }

    let mode_of = |name: &str| {
        listing.iter().find(|s| s.name == name).map(|s| s.mode & 0o7777).expect("entry")
    };
    assert_eq!(mode_of("arp"), 0o664);
    assert_eq!(mode_of("ndb"), 0o666);
    assert_eq!(mode_of("iproute"), 0o664);
    assert_eq!(mode_of("ipselftab"), 0o444);
    assert_eq!(mode_of("log"), 0o666);

    // The root's own stat: name "#I0", network ownership.  The `dev`
    // field is r9's device-table index (DEV_IP = 9); the donor writes the
    // stack number (0) — recorded as a deliberate stat-field divergence.
    let rs = stat_of(&root);
    assert_eq!(rs.name, "#I0", "devip parity: the root stat name");
    assert_eq!(rs.uid, "network", "devip parity: the root uid");
    assert_eq!(rs.muid, "network", "devip parity: the root muid");
    assert_eq!(rs.mode & 0o7777, 0o555, "devip parity: the root perm");
    assert_eq!(rs.r#type, 0, "devip parity: the stat type field is unused");
    assert_eq!(rs.dev, 9, "devip parity: r9's DEV_IP device index");
    assert_eq!(rs.qpath, 1, "devip parity: QID(0,0,Qtopdir)");

    // The qid packing: QID(p,c,y) = (p<<17)|(c<<5)|y (Logtype 5,
    // Logconv 12, Logproto 8).
    for (name, tag) in [("arp", 2u64), ("ndb", 3), ("iproute", 4), ("ipselftab", 5), ("log", 6)] {
        let rec = listing.iter().find(|s| s.name == name).expect("top file");
        assert_eq!(rec.qpath, tag, "devip parity: {name}'s top qid");
    }

    // A protocol directory's stat is network-owned.
    let tcp = walk(&root, b"tcp");
    let ts = stat_of(&tcp);
    assert_eq!(ts.name, "tcp");
    assert_eq!(ts.uid, "network");
    assert_eq!(ts.muid, "network");
    assert_eq!(ts.mode & 0o7777, 0o555);
    assert_eq!(ts.qtyp & 0x80, 0x80, "devip parity: QTDIR on the qid type");
    assert_eq!(ts.qpath, 7, "devip parity: QID(0,0,Qprotodir) for tcp");

    // A conversation directory and its files are the cloner's: the
    // single-user collapse makes that glenda.
    let conv = clone_conv(b"tcp");
    let cd = stat_of(&conv.conv_dir());
    assert_eq!(cd.name, conv.id.to_string(), "devip parity: conv dir name is decimal");
    assert_eq!(cd.uid, "glenda", "devip parity: an open conv's uid");
    assert_eq!(cd.muid, "glenda", "devip parity: an open conv's muid");
    assert_eq!(cd.mode & 0o7777, 0o555);

    let ctl = conv.stat_file(b"ctl");
    assert_eq!(ctl.name, "ctl");
    assert_eq!(ctl.mode & 0o7777, 0o660, "devip parity: ctl carries the conv perm");
    assert_eq!(ctl.length, 0);
    assert_eq!(
        ctl.qpath,
        ((conv.id as u64) << 5) | 11,
        "devip parity: QID(p,conv,Qctl)"
    );
    let data = conv.stat_file(b"data");
    assert_eq!(data.name, "data");
    assert_eq!(data.mode & 0o7777, 0o660);
    assert_eq!(data.length, 0);
    let err = conv.stat_file(b"err");
    assert_eq!(err.name, "err");
    assert_eq!(err.mode & 0o7777, 0o660);
    assert_eq!(err.length, 0);
    for info in ["local", "remote", "status"] {
        let s = conv.stat_file(info.as_bytes());
        assert_eq!(s.mode & 0o7777, 0o444, "devip parity: {info} is 0444");
    }
    // snoop is ipifc-only: a tcp conv dir does not list it.
    assert!(
        devip::walk(&conv.conv_dir(), b"snoop").is_err(),
        "devip parity: snoop is absent outside ipifc"
    );
    // An ipifc conv dir does list snoop (0400).
    let ifc = clone_conv(b"ipifc");
    let mut ifc_dir = open(&ifc.conv_dir(), OREAD);
    let ifc_files: Vec<String> =
        parse_listing(&read_all(&mut ifc_dir)).iter().map(|s| s.name.clone()).collect();
    assert_eq!(
        ifc_files,
        ["ctl", "data", "err", "listen", "local", "remote", "status", "snoop"],
        "devip parity: ip3gen's ipifc file set"
    );
    assert_eq!(ifc.stat_file(b"snoop").mode & 0o7777, 0o400, "devip parity: snoop 0400");
    ifc.close();
    conv.close();
}

#[test]
fn conv_stat_owner_tracks_the_clone_close_reopen_cycle() {
    let _serial = serial();
    let conv = clone_conv(b"udp");
    assert_eq!(stat_of(&conv.conv_dir()).uid, "glenda", "open conv owner");
    devip::close(&conv.ctl);
    assert_eq!(
        stat_of(&conv.conv_dir()).uid, "network",
        "devip parity: closeconv resets the owner to network"
    );
    assert_eq!(
        stat_of(&conv.conv_dir()).muid, "network",
        "devip parity: the closed conv's muid"
    );
    // The first open re-affirms the attacher (single-user: glenda).
    let ctl2 = open(&conv.file(b"ctl"), ORDWR);
    assert_eq!(stat_of(&conv.conv_dir()).uid, "glenda", "reopened conv owner");
    devip::close(&ctl2);
}

// ---------------------------------------------------------------------------
// 2. The protocol surface: ctl/local/remote/status/stats/file sets
// ---------------------------------------------------------------------------

#[test]
fn net_proto_conv_surface_and_stats_files() {
    let _serial = serial();
    for (proto, files) in [
        (b"tcp".as_ref(), 7usize),
        (b"udp".as_ref(), 7),
        (b"icmp".as_ref(), 7),
        (b"icmpv6".as_ref(), 7),
        (b"ipifc".as_ref(), 8),
    ] {
        let conv = clone_conv(proto);
        let mut dir = open(&conv.conv_dir(), OREAD);
        let listing = parse_listing(&read_all(&mut dir));
        assert_eq!(
            listing.len(),
            files,
            "devip parity: {} conv file count",
            String::from_utf8_lossy(proto)
        );

        // ctl returns the plain conv number, no padding and no newline.
        let mut ctl = open(&conv.file(b"ctl"), OREAD);
        let mut_num = read_all(&mut ctl);
        assert_eq!(
            std::str::from_utf8(&mut_num).expect("ctl text"),
            conv.id.to_string(),
            "devip parity: ctl's %lud text"
        );
        devip::close(&ctl);

        // local/remote default to %I!%d\n (IPnoaddr prints "::"); ipifc's
        // local is the per-address override (empty for an unbound conv).
        if proto == b"ipifc" {
            assert_eq!(conv.read_info(b"local"), b"", "devip parity: ipifclocal with no lifcs");
        } else {
            assert_eq!(conv.read_info(b"local"), b"::!0\n", "devip parity: local default");
        }
        assert_eq!(conv.read_info(b"remote"), b"::!0\n", "devip parity: remote default");

        let status = String::from_utf8(conv.read_info(b"status")).expect("status text");
        match proto {
            b"tcp" => assert!(
                status.starts_with("Closed qin 0 qout 0 "),
                "devip parity: an idle tcp conv reads Closed: {status:?}"
            ),
            b"udp" => assert_eq!(
                status, "Open qin 0 qout 0\n",
                "devip parity: udpstate's Open is c->inuse, and a cloned conv is open"
            ),
            b"icmp" | b"icmpv6" => assert_eq!(
                status, "Datagram qin 0 qout 0\n",
                "devip parity: icmpstate's fixed shape"
            ),
            b"ipifc" => assert!(
                status.starts_with("device  maxtu 0 ") && status.ends_with("\n\n"),
                "devip parity: an unbound ipifc's default status line: {status:?}"
            ),
            _ => unreachable!(),
        }

        let mut stats_chan = open(&walk(&conv.dir, b"stats"), OREAD);
        let stats = String::from_utf8(read_all(&mut stats_chan)).expect("stats text");
        let expected: &[&str] = match proto {
            b"tcp" => &[
                "MaxConn", "MaxSegment", "ActiveOpens", "PassiveOpens", "EstabResets",
                "CurrEstab", "InSegs", "OutSegs", "RetransSegs", "RetransSegsSent",
                "RetransTimeouts", "InErrs", "OutRsts", "CsumErrs", "HlenErrs",
                "LenErrs", "OutOfOrder", "Resequenced", "ReseqBytelim", "ReseqPktlim",
                "Delayack", "Wopenack", "Recovery", "RecoveryDone", "RecoveryRTO",
                "RecoveryNoSeq", "RecoveryCwind", "RecoveryPA",
            ],
            b"udp" => &["InDatagrams", "NoPorts", "InErrors", "OutDatagrams"],
            b"icmp" => &["InMsgs", "InErrors", "OutMsgs", "CsumErrs", "LenErrs", "HlenErrs"],
            b"icmpv6" => &[
                "InMsgs", "InErrors", "OutMsgs", "CsumErrs", "LenErrs", "HlenErrs",
                "HoplimErrs", "IcmpCodeErrs", "TargetErrs", "OptlenErrs", "AddrmxpErrs",
                "RouterAddrErrs",
            ],
            b"ipifc" => &[
                "Forwarding", "DefaultTTL", "InReceives", "InHdrErrors", "InAddrErrors",
                "ForwDatagrams", "InUnknownProtos", "InDiscards", "InDelivers",
                "OutRequests", "OutDiscards", "OutNoRoutes", "ReasmTimeout",
                "ReasmReqds", "ReasmOKs", "ReasmFails", "FragOKs", "FragFails",
                "FragCreates",
            ],
            _ => unreachable!(),
        };
        for tag in expected {
            assert!(
                stats.lines().any(|l| l.starts_with(&format!("{tag}: "))),
                "devip parity: {} stats tag {tag}",
                String::from_utf8_lossy(proto)
            );
        }
        if proto == b"udp" {
            assert_eq!(stats.lines().count(), 4, "devip parity: udp's four tagged lines");
        }
        if proto == b"tcp" {
            assert_eq!(stats.lines().count(), 28, "devip parity: tcp's 28 tagged lines");
        }
        if proto == b"ipifc" {
            let m = stats_map(&stats);
            assert_eq!(m.get("DefaultTTL"), Some(&255), "devip parity: DefaultTTL is MAXTTL");
            assert_eq!(m.get("Forwarding"), Some(&0), "devip parity: no forwarding");
        }
        conv.close();
    }
}

// ---------------------------------------------------------------------------
// 3. ndb: strlen semantics, truncate on ORDWR|OTRUNC, Eio past end, vers
// ---------------------------------------------------------------------------

#[test]
fn ndb_write_truncate_and_vers_semantics() {
    let _serial = serial();
    let root = attach();
    let ndb = walk(&root, b"ndb");
    let mut c = open(&ndb, ORDWR);
    // OTRUNC is a raw-bit test in ipopen: ORDWR (2) has no OWRITE bit, so
    // ORDWR|OTRUNC does NOT zero; OWRITE|OTRUNC (and OEXEC|OTRUNC) does.
    assert_eq!(devip::stat(&c, &mut [0u8; 128]).map(|_| ()), Ok(()));

    assert_eq!(devip::write(&mut c, b"hello", 0).expect("ndb write"), 5);
    let s = stat_of(&c);
    assert_eq!(s.length, 5, "devip parity: ndb stat length is strlen");
    assert_eq!(s.vers, 1, "devip parity: ndb.vers bumps per write");
    let mut buf = [0u8; 16];
    assert_eq!(read_once(&mut c, &mut buf), 5);
    assert_eq!(&buf[..5], b"hello");

    // memmove at offset 1 then the donor's NUL at off+n: "hXY".
    assert_eq!(devip::write(&mut c, b"XY", 1).expect("ndb overwrite"), 2);
    let mut buf = [0u8; 16];
    let n = devip::read(&mut c, &mut buf, 0).expect("ndb read at 0") as usize;
    assert_eq!(&buf[..n], b"hXY", "devip parity: ndbwrite's NUL at off+n cuts the tail");
    assert_eq!(stat_of(&c).length, 3);

    // off > strlen is Eio; off+n >= 1024 is Eio.
    assert_eq!(
        devip::write(&mut c, b"z", 4).expect_err("past end"),
        "i/o error",
        "devip parity: off > strlen is Eio"
    );
    let big = [b'a'; 1020];
    devip::write(&mut c, &big, 0).expect("ndb 1020 at 0");
    assert_eq!(
        devip::write(&mut c, b"xxxx", 1020).expect_err("past cap"),
        "i/o error",
        "devip parity: off+n >= 1024 is Eio"
    );
    devip::close(&c);

    // ORDWR|OTRUNC leaves the string; OWRITE|OTRUNC zeroes it.
    let mut w = open(&ndb, OWRITE | OTRUNC);
    assert_eq!(devip::write(&mut w, b"abc", 0).expect("ndb reset write"), 3);
    devip::close(&w);
    let mut c2 = open(&ndb, ORDWR | OTRUNC);
    let mut buf = [0u8; 16];
    assert_eq!(read_once(&mut c2, &mut buf), 3, "devip parity: ORDWR|OTRUNC does not zero");
    assert_eq!(&buf[..3], b"abc");
    devip::close(&c2);
    let mut c3 = open(&ndb, OWRITE | OTRUNC);
    let mut buf = [0u8; 8];
    assert_eq!(read_once(&mut c3, &mut buf), 0, "devip parity: OWRITE|OTRUNC zeroes");
    devip::close(&c3);
}

// ---------------------------------------------------------------------------
// 4. /net/log: flags verbs, unknown-verb string, blocking read feed
// ---------------------------------------------------------------------------

#[test]
fn netlog_flags_verbs_and_read() {
    let _serial = serial();
    let root = attach();
    let log = walk(&root, b"log");
    let mut l = open(&log, ORDWR);

    assert_eq!(
        ctl_write(&mut l, b"set").expect_err("bare set"),
        "too few arguments for netlog control message"
    );
    assert_eq!(
        ctl_write(&mut l, b"frobnicate x").expect_err("unknown verb"),
        "unknown control message",
        "devip parity: lookupcmd's error prefix (the dynamic quoted tail is an ABI limit)"
    );

    ctl_write(&mut l, b"set tcp").expect("set tcp");
    // A checksum verb emits the OQ-4 note under the tcp flag.
    let mut t = clone_conv(b"tcp");
    ctl_write(&mut t.ctl, b"checksum 0").expect("checksum note");
    let mut line = [0u8; 256];
    let n = read_once(&mut l, &mut line);
    let text = String::from_utf8_lossy(&line[..n]).into_owned();
    assert!(text.contains("checksum"), "devip parity: the log feed carries the note: {text:?}");
    ctl_write(&mut l, b"clear tcp").expect("clear tcp");
    t.close();
    devip::close(&l);
}

// ---------------------------------------------------------------------------
// 5. /net/arp: whole-line reads, the 90-byte line, stat length 0, verbs
// ---------------------------------------------------------------------------

#[test]
fn arp_lines_offset_stat_and_formats() {
    let _serial = serial();
    let root = attach();
    let arp = walk(&root, b"arp");
    let mut a = open(&arp, ORDWR);
    ctl_write(&mut a, b"flush").expect("arp flush");

    ctl_write(&mut a, b"add ether 10.1.2.3 aa:bb:cc:dd:ee:ff").expect("arp add");
    let s = stat_of(&a);
    assert_eq!(s.length, 0, "devip parity: ip1gen gives arp length 0");

    // arpread reads len/90 WHOLE lines: a short buffer gets none of a line.
    let mut short = [0u8; 100];
    let n = read_once(&mut a, &mut short);
    assert_eq!(n, 90, "devip parity: arpread rounds the read down to whole lines");
    let text = String::from_utf8_lossy(&short[..90]).into_owned();
    assert_eq!(text.len(), 90, "devip parity: Alinelen 90");
    assert!(text.starts_with("ether "), "devip parity: medium column");
    assert!(text.contains(" OK      "), "devip parity: arpstate column");
    assert!(text.contains("10.1.2.3"), "devip parity: address column");
    assert!(text.contains("aa:bb:cc:dd:ee:ff"), "devip parity: the pinned mac spelling");
    assert!(text.ends_with('\n'));

    let mut one = [0u8; 90];
    assert_eq!(read_once(&mut a, &mut one), 0, "devip parity: offset 90 is past the one entry");
    let mut mis = [0u8; 90];
    assert_eq!(devip::read(&mut a, &mut mis, 45).expect("misaligned"), 0);

    assert_eq!(
        ctl_write(&mut a, b"add bogus 10.1.2.3 aa:bb:cc:dd:ee:ff").expect_err("bad medium"),
        "bad arp"
    );
    assert_eq!(
        ctl_write(&mut a, b"add ether 10.1.2.3 zz:bb:cc:dd:ee:ff").expect_err("bad mac"),
        "bad arp"
    );
    assert_eq!(
        ctl_write(&mut a, b"del 10.1.2.3 extra").expect_err("bad del"),
        "bad arg in system call"
    );
    ctl_write(&mut a, b"del 10.1.2.3").expect("arp del");
    let mut after = [0u8; 90];
    assert_eq!(read_once(&mut a, &mut after), 0, "devip parity: del removes the entry");
    devip::close(&a);
}

// ---------------------------------------------------------------------------
// 6. /net/iproute: flags, tag, ifc column, flush semantics
// ---------------------------------------------------------------------------

#[test]
fn iproute_verbs_format_and_flush_semantics() {
    let _serial = serial();
    let root = attach();
    let route = walk(&root, b"iproute");
    let mut r = open(&route, ORDWR);
    ctl_write(&mut r, b"flush").expect("flush");

    ctl_write(&mut r, b"add 10.0.0.0 255.0.0.0 10.0.0.2").expect("add /8");
    ctl_write(&mut r, b"add 10.0.0.1 255.255.255.255 0.0.0.0").expect("add host");
    ctl_write(&mut r, b"tag keep").expect("tag keep");
    ctl_write(&mut r, b"add 192.168.1.0 255.255.255.0 10.0.0.3").expect("tagged add");
    ctl_write(&mut r, b"tag drop").expect("tag drop");
    ctl_write(&mut r, b"add 172.16.0.0 255.240.0.0 10.0.0.4").expect("drop-tagged add");

    let text = String::from_utf8(read_all(&mut r)).expect("route text");
    let lines = route_lines(&text);
    let find = |target: &str, mask: &str| {
        lines
            .iter()
            .find(|l| l.first() == Some(&target) && l.get(1) == Some(&mask))
            .unwrap_or_else(|| panic!("devip parity: route line {target} {mask}: {text:?}"))
    };
    let plain = find("10.0.0.0", "255.0.0.0");
    assert_eq!(plain[3], "4", "devip parity: a routewrite route carries Rv4 only");
    assert_eq!(plain[4], "none", "devip parity: routewrite's default tag is none");
    assert!(
        text.lines().any(|l| l.ends_with("4    none   -")),
        "devip parity: rformat's %3s ifc column (\"  -\"): {text:?}"
    );
    let host = find("10.0.0.1", "255.255.255.255");
    assert_eq!(host[3], "4b", "devip parity: an all-ones mask is Rbcast");
    assert_eq!(find("192.168.1.0", "255.255.255.0")[4], "keep");
    assert_eq!(find("172.16.0.0", "255.240.0.0")[4], "drop");

    // flush <tag> removes only that tag; flush with no argument removes
    // every non-ifc route.
    ctl_write(&mut r, b"flush keep").expect("flush keep");
    r.offset = 0;
    let text = String::from_utf8(read_all(&mut r)).expect("route text 2");
    assert!(!text.contains("192.168.1.0"), "devip parity: flush keep removed the keep route");
    assert!(text.contains("172.16.0.0"), "devip parity: flush keep left drop");
    assert!(text.contains("10.0.0.0"), "devip parity: an untagged route is not tag keep");

    // A bound interface's routes survive a plain flush (routeflush skips
    // Rifc) and print the interface conv number in the last column.
    with_loopback(|lo| {
        loopback_add(lo, b"127.0.0.1", b"255.0.0.0");
        r.offset = 0;
        let text = String::from_utf8(read_all(&mut r)).expect("route text 3");
        let line = text
            .lines()
            .find(|l| l.contains("127.0.0.0") && l.contains("255.0.0.0"))
            .unwrap_or_else(|| panic!("devip parity: the ifc route: {text:?}"));
        assert!(line.contains("4iu"), "devip parity: the ifc route flags: {line:?}");
        assert!(line.contains("ifc"), "devip parity: the static ifc tag: {line:?}");
        let want_id = lo.id.to_string();
        assert_eq!(
            line.split_whitespace().last(),
            Some(want_id.as_str()),
            "devip parity: the %3s interface column is the conv number: {line:?}"
        );
        ctl_write(&mut r, b"flush").expect("plain flush");
        r.offset = 0;
        let text = String::from_utf8(read_all(&mut r)).expect("route text 4");
        assert!(
            text.contains("127.0.0.0"),
            "devip parity: routeflush preserves Rifc routes: {text:?}"
        );
        assert!(!text.contains("172.16.0.0"), "devip parity: plain flush dropped the user route");
        loopback_remove(lo, b"127.0.0.1", b"255.0.0.0");
    });
    devip::close(&r);
}

// ---------------------------------------------------------------------------
// 7. ipifc: status/local/maxtu/ra6/add6 parsers and the selftab counts
// ---------------------------------------------------------------------------

#[test]
fn ipifc_status_local_selftab_and_parsing() {
    let _serial = serial();

    // An unbound ipifc conv still has an Ipifc structure in the donor:
    // its status is the zeroed device line plus the no-lifc blank line.
    let unbound = clone_conv(b"ipifc");
    let status = String::from_utf8(unbound.read_info(b"status")).expect("unbound status");
    assert!(
        status.starts_with("device  maxtu 0 sendra 0 recvra 0 ") && status.ends_with("\n\n"),
        "devip parity: ipifcstate on an unbound conv: {status:?}"
    );
    unbound.close();

    with_loopback(|lo| {
        loopback_add(lo, b"127.0.0.1", b"255.0.0.0");
        let st = String::from_utf8(lo_status(lo)).expect("status text");
        assert!(
            st.starts_with(&format!("device loopback{} maxtu 16384 ", lo.id)),
            "devip parity: the devname is loopback + the FULL conv id: {st:?}"
        );
        assert!(st.contains("sendra 0 recvra 0 mflag 0 oflag 0 maxraint 600000 minraint 200000"));
        assert!(st.contains("ttl 255 routerlt 1800000"), "devip parity: ipifcbind defaults: {st:?}");
        let addr_line = st
            .lines()
            .find(|l| l.starts_with('\t') && l.contains("127.0.0.1"))
            .unwrap_or_else(|| panic!("devip parity: the per-address status line: {st:?}"));
        assert!(addr_line.contains("255.0.0.0"), "devip parity: the mask column");
        assert!(addr_line.contains("127.0.0.0"), "devip parity: the remote/net column");
        assert!(addr_line.contains("4294967295"), "devip parity: the ~0 lifetimes");

        // local: the lifc's linked self addresses, most recent first.
        let local = String::from_utf8(lo_local(lo)).expect("local text");
        let line = local
            .lines()
            .find(|l| l.contains("127.0.0.1") && l.contains("->"))
            .unwrap_or_else(|| panic!("devip parity: the local line: {local:?}"));
        assert!(line.contains("255.255.255.255"), "devip parity: the all-ones self link: {line:?}");
        assert!(line.contains("127.0.0.0"), "devip parity: the network self link: {line:?}");

        // selftab: the use count is the number of lifc links; flags are
        // routetype's version + u/b/m.
        let tab = String::from_utf8(lo_selftab()).expect("selftab text");
        let lines = selftab_lines(&tab);
        let get = |addr: &str| {
            lines
                .iter()
                .find(|(a, _, _)| a == addr)
                .cloned()
                .unwrap_or_else(|| panic!("devip parity: selftab {addr}: {tab:?}"))
        };
        assert_eq!(get("127.0.0.1"), ("127.0.0.1".into(), 1, "6u".into()));
        assert_eq!(get("127.0.0.0"), ("127.0.0.0".into(), 1, "6b".into()));
        assert_eq!(get("255.255.255.255"), ("255.255.255.255".into(), 1, "6b".into()));
        let v6ish_bcast = lines
            .iter()
            .find(|(a, _, f)| f == "6b" && a != "127.0.0.0" && a != "255.255.255.255")
            .unwrap_or_else(|| panic!("devip parity: the non-v4 bcast self entry: {tab:?}"));
        assert_eq!(v6ish_bcast.1, 1, "devip parity: one lifc link");

        loopback_add(lo, b"127.0.0.2", b"255.0.0.0");
        let tab2 = String::from_utf8(lo_selftab()).expect("selftab text 2");
        let lines2 = selftab_lines(&tab2);
        let count = |addr: &str| {
            lines2.iter().find(|(a, _, _)| a == addr).map(|(_, n, _)| *n).unwrap_or(0)
        };
        assert_eq!(count("127.0.0.0"), 2, "devip parity: two lifcs share the network entry");
        assert_eq!(count("255.255.255.255"), 2, "devip parity: two lifcs share all-ones");
        assert_eq!(count("127.0.0.1"), 1);
        assert_eq!(count("127.0.0.2"), 1);
        loopback_remove(lo, b"127.0.0.2", b"255.0.0.0");
        let tab3 = String::from_utf8(lo_selftab()).expect("selftab text 3");
        assert_eq!(
            selftab_lines(&tab3).iter().find(|(a, _, _)| a == "127.0.0.0").map(|(_, n, _)| *n),
            Some(1),
            "devip parity: the survivor keeps one link"
        );

        // strtoul(base 0) on mtu; atol(base 0) on ra6.
        ctl_write(&mut lo.ctl, b"mtu 0x5f0").expect("mtu 0x5f0");
        ctl_write(&mut lo.ctl, b"ra6 ttl 0x40").expect("ra6 ttl 0x40");
        let st = String::from_utf8(lo_status(lo)).expect("status text 2");
        assert!(st.contains("maxtu 1520"), "devip parity: mtu parses base 0: {st:?}");
        assert!(st.contains("ttl 64"), "devip parity: ra6 values parse base 0: {st:?}");

        // add6's negative prefix length is the donor's arm before pref2addr.
        let e = ctl_write(&mut lo.ctl, b"add6 fec0:: -1").expect_err("negative plen");
        assert_eq!(e, "negative ipv6 prefix length");

        loopback_remove(lo, b"127.0.0.1", b"255.0.0.0");
        // With no lifcs the donor appends a blank line after the device line.
        let st = String::from_utf8(lo_status(lo)).expect("status text 3");
        assert!(st.ends_with("\n\n"), "devip parity: ipifcstate's no-lifc blank line: {st:?}");
    });
}

fn lo_status(lo: &mut Loopback) -> Vec<u8> {
    let conv = walk(&lo.dir, lo.id.to_string().as_bytes());
    let mut c = open(&walk(&conv, b"status"), OREAD);
    read_all(&mut c)
}

fn lo_local(lo: &mut Loopback) -> Vec<u8> {
    let conv = walk(&lo.dir, lo.id.to_string().as_bytes());
    let mut c = open(&walk(&conv, b"local"), OREAD);
    read_all(&mut c)
}

fn lo_selftab() -> Vec<u8> {
    let root = attach();
    let st = walk(&root, b"ipselftab");
    let mut c = open(&st, OREAD);
    read_all(&mut c)
}

// ---------------------------------------------------------------------------
// 8. addmulti/remmulti: the donor's field order and membership lifetime
// ---------------------------------------------------------------------------

#[test]
fn addmulti_remmulti_order_and_selftab_visibility() {
    let _serial = serial();
    with_loopback(|lo| {
        loopback_add(lo, b"127.0.0.1", b"255.0.0.0");
        let mut u = clone_conv(b"udp");
        ctl_write(&mut u.ctl, b"connect 224.0.0.1!7200").expect("udp connect multicast");

        // 2-field form: the interface address; the group is c->raddr.
        ctl_write(&mut u.ctl, b"addmulti 127.0.0.1").expect("addmulti 2-field");
        let tab = String::from_utf8(lo_selftab()).expect("selftab");
        let line = selftab_lines(&tab)
            .into_iter()
            .find(|(a, _, _)| a == "224.0.0.1")
            .unwrap_or_else(|| panic!("devip parity: the multicast self entry: {tab:?}"));
        assert_eq!(line.2, "6m", "devip parity: Rmulti's flag");
        assert_eq!(line.1, 1, "devip parity: one membership link");

        // 3-field form: f[1] is the INTERFACE address, f[2] the group.
        ctl_write(&mut u.ctl, b"addmulti 127.0.0.1 224.0.0.2").expect("addmulti 3-field");
        let tab = String::from_utf8(lo_selftab()).expect("selftab 2");
        assert!(
            selftab_lines(&tab).iter().any(|(a, _, _)| a == "224.0.0.2"),
            "devip parity: the 3-field group is f[2]: {tab:?}"
        );

        // remmulti's operand is the interface; the group is c->raddr.
        ctl_write(&mut u.ctl, b"remmulti 127.0.0.1").expect("remmulti");
        let tab = String::from_utf8(lo_selftab()).expect("selftab 3");
        let lines = selftab_lines(&tab);
        assert!(!lines.iter().any(|(a, _, _)| a == "224.0.0.1"), "devip parity: raddr group left");
        assert!(
            lines.iter().any(|(a, _, _)| a == "224.0.0.2"),
            "devip parity: remmulti leaves the other membership: {tab:?}"
        );

        // closeconv drops every remaining membership.
        u.close();
        let tab = String::from_utf8(lo_selftab()).expect("selftab 4");
        assert!(
            !selftab_lines(&tab).iter().any(|(a, _, _)| a == "224.0.0.2"),
            "devip parity: closeconv's ipifcremmulti sweep: {tab:?}"
        );
        loopback_remove(lo, b"127.0.0.1", b"255.0.0.0");
    });
}

// ---------------------------------------------------------------------------
// 9. UDP over the real loopback: announce/listen/spawn, status, data len
// ---------------------------------------------------------------------------

#[test]
fn udp_loopback_surface_status_and_data_len() {
    let _serial = serial();
    with_loopback(|lo| {
        loopback_add(lo, b"127.0.0.1", b"255.0.0.0");

        let mut server = clone_conv(b"udp");
        ctl_write(&mut server.ctl, b"announce 127.0.0.1!7300").expect("udp announce");
        let mut client = clone_conv(b"udp");
        ctl_write(&mut client.ctl, b"connect 127.0.0.1!7300").expect("udp connect");

        // A datagram to the announced conv spawns an incoming call on the
        // listen open (Fsnewcall); its queue is the conv's data length.
        let mut cd = open(&client.file(b"data"), ORDWR);
        assert_eq!(devip::write(&mut cd, b"ping", 0).expect("udp write"), 4);

        let listen = walk(&server.conv_dir(), b"listen");
        let mut incoming_ctl = open(&listen, ORDWR);
        let mut nb = [0u8; 32];
        let n = read_once(&mut incoming_ctl, &mut nb);
        let nid: usize = std::str::from_utf8(&nb[..n])
            .expect("incoming ctl text")
            .parse()
            .expect("incoming conv id");
        let incoming_dir = walk(&server.dir, nid.to_string().as_bytes());

        // udpstate's Open is c->inuse; a cloned/announced/spawned conv is
        // in use, a closed one is not.
        let srv_status = {
            let mut c = open(&walk(&server.conv_dir(), b"status"), OREAD);
            String::from_utf8(read_all(&mut c)).expect("server status")
        };
        assert_eq!(srv_status, "Open qin 0 qout 0\n", "devip parity: announced udp status");
        let inc_status = {
            let mut c = open(&walk(&incoming_dir, b"status"), OREAD);
            String::from_utf8(read_all(&mut c)).expect("incoming status")
        };
        assert_eq!(inc_status, "Open qin 4 qout 0\n", "devip parity: spawned udp status + qin");

        // ip3gen's data length is qlen(c->rq): the spawned conv's dataq.
        assert_eq!(
            stat_of(&walk(&incoming_dir, b"data")).length,
            4,
            "devip parity: the udp data stat length"
        );
        let mut idata = open(&walk(&incoming_dir, b"data"), ORDWR);
        let mut ib = [0u8; 16];
        let n = read_once(&mut idata, &mut ib);
        assert_eq!(&ib[..n], b"ping", "devip parity: the spawned conv read");
        assert_eq!(devip::write(&mut idata, b"pong", 0).expect("spawned reply"), 4);
        devip::close(&idata);

        let mut rb = [0u8; 16];
        let n = read_once(&mut cd, &mut rb);
        assert_eq!(&rb[..n], b"pong", "devip parity: the client got the reply");
        devip::close(&cd);

        let root = attach();
        let udp = walk(&root, b"udp");
        let mut stats = open(&walk(&udp, b"stats"), OREAD);
        let m = stats_map(&String::from_utf8(read_all(&mut stats)).expect("udp stats"));
        assert!(m.get("InDatagrams").copied().unwrap_or(0) >= 2, "devip parity: UDP RX counted");
        assert!(m.get("OutDatagrams").copied().unwrap_or(0) >= 2, "devip parity: UDP TX counted");

        devip::close(&incoming_ctl);
        client.close();
        server.close();
        loopback_remove(lo, b"127.0.0.1", b"255.0.0.0");
    });
}

// ---------------------------------------------------------------------------
// 10. TCP over the real loopback: exchange, the OutRsts index, err length
// ---------------------------------------------------------------------------

#[test]
fn tcp_loopback_exchange_stats_outrsts_and_err_stat_len() {
    let _serial = serial();
    with_loopback(|lo| {
        loopback_add(lo, b"127.0.0.1", b"255.0.0.0");

        let root = attach();
        let tcp = walk(&root, b"tcp");
        let read_tcp_stats = || {
            let mut s = open(&walk(&tcp, b"stats"), OREAD);
            stats_map(&String::from_utf8(read_all(&mut s)).expect("tcp stats"))
        };
        let base = read_tcp_stats();

        let mut server = clone_conv(b"tcp");
        ctl_write(&mut server.ctl, b"announce 127.0.0.1!7400").expect("tcp announce");
        let mut client = clone_conv(b"tcp");
        ctl_write(&mut client.ctl, b"connect 127.0.0.1!7400").expect("tcp connect");

        let srv_status = {
            let mut c = open(&walk(&server.conv_dir(), b"status"), OREAD);
            String::from_utf8(read_all(&mut c)).expect("server status")
        };
        assert!(srv_status.starts_with("Listen qin 0 qout 0 "), "devip parity: announced tcp status: {srv_status:?}");
        let cli_status = {
            let mut c = open(&walk(&client.conv_dir(), b"status"), OREAD);
            String::from_utf8(read_all(&mut c)).expect("client status")
        };
        assert!(
            cli_status.starts_with("Established qin 0 qout 0 "),
            "devip parity: the connected client's status: {cli_status:?}"
        );

        let listen = walk(&server.conv_dir(), b"listen");
        let mut incoming_ctl = open(&listen, ORDWR);
        let mut nb = [0u8; 32];
        let n = read_once(&mut incoming_ctl, &mut nb);
        let nid: usize = std::str::from_utf8(&nb[..n])
            .expect("incoming ctl text")
            .parse()
            .expect("incoming conv id");
        let incoming_dir = walk(&server.dir, nid.to_string().as_bytes());

        let mut cd = open(&client.file(b"data"), ORDWR);
        assert_eq!(devip::write(&mut cd, b"ping", 0).expect("client write"), 4);
        assert_eq!(
            stat_of(&walk(&incoming_dir, b"data")).length,
            4,
            "devip parity: the tcp data stat length is the receive queue"
        );
        let mut idata = open(&walk(&incoming_dir, b"data"), ORDWR);
        let mut ib = [0u8; 16];
        let n = read_once(&mut idata, &mut ib);
        assert_eq!(&ib[..n], b"ping", "devip parity: the accepted conv read");
        let inc_status = {
            let mut c = open(&walk(&incoming_dir, b"status"), OREAD);
            String::from_utf8(read_all(&mut c)).expect("incoming status")
        };
        assert!(
            inc_status.starts_with("Established qin 0 qout 0 "),
            "devip parity: the accepted conv is Established: {inc_status:?}"
        );
        assert_eq!(devip::write(&mut idata, b"pong", 0).expect("accepted write"), 4);
        devip::close(&idata);
        let mut rb = [0u8; 16];
        let n = read_once(&mut cd, &mut rb);
        assert_eq!(&rb[..n], b"pong", "devip parity: the client got the echo");
        devip::close(&cd);

        let after_x = read_tcp_stats();
        assert_eq!(
            after_x.get("ActiveOpens").copied().unwrap_or(0),
            base.get("ActiveOpens").copied().unwrap_or(0) + 1,
            "devip parity: ActiveOpens"
        );
        assert_eq!(
            after_x.get("PassiveOpens").copied().unwrap_or(0),
            base.get("PassiveOpens").copied().unwrap_or(0) + 1,
            "devip parity: PassiveOpens"
        );

        // tcpctl's hangup is an abort (RST): OutRsts moves, CsumErrs does not.
        ctl_write(&mut client.ctl, b"hangup").expect("hangup");
        let after_abort = read_tcp_stats();
        assert_eq!(
            after_abort.get("OutRsts").copied().unwrap_or(0),
            base.get("OutRsts").copied().unwrap_or(0) + 1,
            "devip parity: OutRsts is statnames[] index 12 (after InErrs)"
        );
        assert_eq!(
            after_abort.get("CsumErrs").copied().unwrap_or(0),
            base.get("CsumErrs").copied().unwrap_or(0),
            "devip parity: an abort is not a checksum error"
        );

        // A refused connect hangs the reason on the conv: data errors with
        // Ehungup, err's stat length is the message's BYTES.
        let mut refused = clone_conv(b"tcp");
        let e = ctl_write(&mut refused.ctl, b"connect 127.0.0.1!1").expect_err("refused");
        assert_eq!(e, "connection refused", "devip parity: Econrefused");
        assert_eq!(
            stat_of(&refused.file(b"err")).length,
            "connection refused".len() as u64,
            "devip parity: err stat length is qlen(eq), not the message count"
        );
        let mut err = open(&refused.file(b"err"), OREAD);
        let mut eb = [0u8; 64];
        let n = read_once(&mut err, &mut eb);
        assert_eq!(&eb[..n], b"connection refused", "devip parity: the err message");
        devip::close(&err);
        assert_eq!(stat_of(&refused.file(b"err")).length, 0, "devip parity: the queue drained");
        let mut rd = open(&refused.file(b"data"), OREAD);
        let e = devip::read(&mut rd, &mut eb, u64::MAX).expect_err("hungup data");
        assert_eq!(e, "i/o on hungup channel", "devip parity: qhangup's Ehungup");
        devip::close(&rd);
        let st = {
            let mut c = open(&walk(&refused.conv_dir(), b"status"), OREAD);
            String::from_utf8(read_all(&mut c)).expect("refused status")
        };
        assert!(st.starts_with("Closed qin 0 qout 0 "), "devip parity: localclose's Closed: {st:?}");
        refused.close();

        devip::close(&incoming_ctl);
        client.close();
        server.close();
        loopback_remove(lo, b"127.0.0.1", b"255.0.0.0");
    });
}
