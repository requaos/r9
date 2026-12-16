//! `std::sys::net` for r9: TCP and UDP over the kernel's conversations.
//!
//! # Where the kernel's network is
//!
//! Plan 9 keeps its protocols in the name space: `/net/tcp` and
//! `/net/udp`, bound from the kernel's `#I` device, and a program dials
//! through them.  A socket does the same: `/net/<protocol>/clone` when
//! the name space has it, and the kernel's own `#I0` when it does not —
//! the chain image every shell gate boots binds nothing there, and a
//! program that finds no `/net` is not refused for it.  Both names reach
//! one kernel table: a conversation made through one is the same through
//! the other, and a socket keeps the name it was made by.
//!
//! # A conversation
//!
//! A socket is a conversation (`port/src/devip`, the donor's devip):
//! `clone` opened read-write makes one, and its descriptor is the ctl
//! file — a read of which is the conversation's number, in plain decimal.
//! `N/data` carries the bytes; `N/local` and `N/remote` are the addresses
//! as `%I!%d`.  A conversation lives while any of its files is open: a
//! stream keeps the data file alone and opens the ctl by its number for
//! the verbs it needs (`shutdown`, `ttl`), and its last descriptor going
//! closes the conversation — for TCP gracefully, the FIN after the queued
//! bytes.  A ctl write is cut at 63 bytes and split on blanks; a dial
//! text is never longer.
//!
//! # TCP
//!
//! `TcpListener::bind` is `announce <port>` (any address) or
//! `announce <addr>!<port>` — only an address that is the machine's own,
//! so an unspecified one is the bare form.  `accept` opens `N/listen`,
//! which hands back the new conversation's ctl.  `TcpStream::connect` is
//! `connect <ip>!<port>` — the kernel's unbracketed dial text, in either
//! family — and the write answers when the handshake does: "connection
//! refused", or "connection timed out" at the kernel's own deadline,
//! 120 s.  A TCP read is a byte stream, end of file at the peer's close.
//! The kernel builds its TCP without Nagle's algorithm and without
//! delayed acknowledgements: `nodelay` is true and always was.  A
//! shutdown of the write side is the ctl's `close` — and once it is
//! written the read side ends too, after what the kernel has buffered.
//!
//! # UDP
//!
//! Every socket is announced in `headers` mode: each datagram carries the
//! 52-byte header — the remote, local and interface addresses in 16 bytes
//! (v4 mapped), then the two ports big-endian.  `connect` is the std's
//! own: the socket remembers a destination, `send` and `recv` use it,
//! `recv` is not answered another sender's datagram, and `send_to` goes
//! wherever it is told.  The kernel's `connect` verb is not used: it makes
//! a conversation point-to-point for good.
//!
//! # What is refused
//!
//! There is no non-blocking mode and no poll on r9: a blocked read is a
//! thread.  What has no verb on the kernel is refused, as `Unsupported`
//! with the reason in the message — never accepted and never ignored:
//! non-blocking; the timeouts (a TCP read answers a posted note with
//! "interrupted", so a read timeout is buildable and is not built yet,
//! and the UDP read, the TCP write, the connect and the accept have no
//! such arm); a connect's deadline shorter than the kernel's; peek; linger
//! on; the read half of a shutdown; a listener that takes v6 alone; and
//! broadcast and the multicast knobs and memberships (the kernel records
//! a membership on a conversation connected to its group, which a bound
//! socket is not).
//!
//! # Names
//!
//! A name is resolved as `dial(2)` resolves one: `tcp!host!port` written
//! to `/net/cs` and every translation read back (`cs.rs`).  With no
//! connection server the host is taken as the literal the kernel would
//! take, and anything else is refused.

#![forbid(unsafe_code)]

use core::fmt::Write;

use crate::fmt;
use crate::io::{self, BorrowedCursor, IoSlice, IoSliceMut};
use crate::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV4, SocketAddrV6, ToSocketAddrs,
};
use crate::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use crate::sync::atomic::{
    AtomicU32, AtomicU64,
    Ordering::{Acquire, Relaxed, Release},
};
use crate::sys::pal::{cvt, raw, rt};
use crate::time::Duration;

use super::each_addr;

mod cs;

/// The two protocols a socket is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Protocol {
    Tcp,
    Udp,
}

impl Protocol {
    const fn name(self) -> &'static [u8] {
        match self {
            Protocol::Tcp => b"tcp",
            Protocol::Udp => b"udp",
        }
    }
}

/// Where the kernel's network tree is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tree {
    /// The name space's `/net`.
    Net,
    /// The kernel's device, by its own name.
    Device,
}

impl Tree {
    const fn prefix(self) -> &'static [u8] {
        match self {
            Tree::Net => b"/net",
            Tree::Device => b"#I0",
        }
    }
}

/// Space for a two-digit conversation number and the trailing NUL, e.g. `#I0/tcp/63/listen`.
const NAME_MAX: usize = 24;

/// A name of the tree, NUL-terminated as `raw::open` takes it.
struct Name {
    bytes: [u8; NAME_MAX],
    len: usize,
}

/// `<tree>/<protocol>/[<conv>/]<file>`, NUL-terminated. `devip` numbers
/// conversations from 0 to 63 (`NCONV` in `devip/conv.rs`).
fn name(tree: Tree, protocol: Protocol, conv: Option<usize>, file: &[u8]) -> Name {
    fn put(out: &mut Name, bytes: &[u8]) {
        out.bytes[out.len..out.len + bytes.len()].copy_from_slice(bytes);
        out.len += bytes.len();
    }
    let mut out = Name { bytes: [0; NAME_MAX], len: 0 };
    put(&mut out, tree.prefix());
    put(&mut out, b"/");
    put(&mut out, protocol.name());
    put(&mut out, b"/");
    if let Some(conv) = conv {
        debug_assert!(conv < 100, "a conversation number past two digits");
        if conv >= 10 {
            put(&mut out, &[b'0' + (conv / 10) as u8]);
        }
        put(&mut out, &[b'0' + (conv % 10) as u8]);
        put(&mut out, b"/");
    }
    put(&mut out, file);
    out.bytes[out.len] = 0;
    out.len += 1;
    out
}

/// The most a ctl text is: a dial text is 63 bytes to the kernel, and
/// `connect `/`announce ` beside it.
const TEXT_MAX: usize = 64;

/// A ctl text, written into a fixed buffer.
struct Text {
    bytes: [u8; TEXT_MAX],
    len: usize,
}

impl Text {
    const fn new() -> Text {
        Text { bytes: [0; TEXT_MAX], len: 0 }
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Write for Text {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        if end > self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// A conversation file read whole — `local`, `remote`, the number in
/// ctl — which the kernel writes in far less than this.
const FILE_MAX: usize = 128;

/// A fresh conversation: cloned at the name space's `/net` when that tree
/// has the protocol, at the kernel's device otherwise.  Its ctl's
/// descriptor, and the tree it lives in.
fn cloned(protocol: Protocol) -> io::Result<(usize, Tree)> {
    for tree in [Tree::Net, Tree::Device] {
        let path = name(tree, protocol, None, b"clone");
        let fd = raw::open(&path.bytes[..path.len], raw::ORDWR);
        if fd >= 0 {
            return Ok((fd as usize, tree));
        }
        // `/net` without the protocol is the name space's answer, not an
        // error here; the device's own answer below is the error.
    }
    match cvt(-1) {
        Ok(_) => unreachable!("cvt(-1) is an error"),
        Err(err) => Err(err),
    }
}

/// The conversation's number, read from its ctl.
fn conversation(ctl: usize) -> io::Result<usize> {
    let mut buf = [0u8; 16];
    let n = cvt(raw::pread(ctl, &mut buf, raw::STREAM))?;
    let text = core::str::from_utf8(&buf[..n]).map_err(|_| {
        io::const_error!(io::ErrorKind::InvalidData, "a conversation's number is not text")
    })?;
    text.trim().parse().map_err(|_| {
        io::const_error!(io::ErrorKind::InvalidData, "a conversation's number is not a number")
    })
}

/// One ctl verb, written to the ctl the descriptor is.
fn ctl_write(fd: usize, text: &[u8]) -> io::Result<()> {
    cvt(raw::pwrite(fd, text, 0)).map(|_| ())
}

/// One ctl verb, written to the conversation's ctl by its number: opened,
/// written, closed.
fn verb(tree: Tree, protocol: Protocol, conv: usize, text: &[u8]) -> io::Result<()> {
    let path = name(tree, protocol, Some(conv), b"ctl");
    let fd = cvt(raw::open(&path.bytes[..path.len], raw::OWRITE))?;
    let written = cvt(raw::pwrite(fd, text, 0));
    let closed = cvt(raw::close(fd));
    written.and(closed).map(|_| ())
}

/// `local` or `remote` of the conversation: `%I!%d`.
fn address(tree: Tree, protocol: Protocol, conv: usize, remote: bool) -> io::Result<SocketAddr> {
    let path = name(tree, protocol, Some(conv), if remote { b"remote" } else { b"local" });
    let fd = cvt(raw::open(&path.bytes[..path.len], raw::OREAD))?;
    let mut buf = [0u8; FILE_MAX];
    let read = cvt(raw::pread(fd, &mut buf, raw::STREAM));
    let _ = raw::close(fd);
    let n = read?;
    parse_address(&buf[..n]).ok_or_else(|| {
        io::const_error!(io::ErrorKind::InvalidData, "the kernel's address text is not one")
    })
}

/// The kernel's `%I!%d`: a dotted quad, or v6 hex groups, then the port.
fn parse_address(text: &[u8]) -> Option<SocketAddr> {
    let at = text.iter().position(|&b| b == b'!')?;
    let ip = core::str::from_utf8(&text[..at]).ok()?;
    let port = core::str::from_utf8(&text[at + 1..]).ok()?.trim().parse().ok()?;
    let ip = if ip.contains(':') {
        IpAddr::V6(ip.parse::<Ipv6Addr>().ok()?)
    } else {
        IpAddr::V4(ip.parse::<Ipv4Addr>().ok()?)
    };
    Some(SocketAddr::new(ip, port))
}

/// `announce <port>` for any address, `announce <addr>!<port>` for the one
/// named: the kernel takes only an address that is its own.
fn announce(addr: SocketAddr, text: &mut Text) -> io::Result<()> {
    let written = if addr.ip().is_unspecified() {
        write!(text, "announce {}", addr.port())
    } else {
        write!(text, "announce {}!{}", addr.ip(), addr.port())
    };
    written.map_err(|_| {
        io::const_error!(io::ErrorKind::InvalidInput, "the address's text is too long")
    })
}

/// What has no verb on the kernel: refused, and the message says what.
fn refused<T>(what: &'static str) -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::Unsupported, what))
}

const NO_NONBLOCKING: &str = "r9 has no non-blocking mode: a blocked read is a thread";
const NO_TIMEOUT: &str = "r9's conversations have no timeouts built yet";
const NO_PEEK: &str = "r9's conversations cannot peek: read, in a thread";

/// A time to live as the kernel takes it: 1 to 255.
fn check_ttl(ttl: u32) -> io::Result<()> {
    if ttl == 0 || ttl > 255 {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "set_ttl: value must be between 1 and 255"
        ));
    }
    Ok(())
}

/// The kernel's own time to live at a conversation's clone (`devip/conv.rs`:
/// `MAX_TTL`).
const MAX_TTL: u32 = 255;

// ---------------------------------------------------------------------------
// TCP
// ---------------------------------------------------------------------------

/// A TCP stream: the conversation's data file, and what a verb needs to
/// find the ctl again.
pub struct TcpStream {
    fd: usize,
    conv: usize,
    tree: Tree,
    local: SocketAddr,
    peer: SocketAddr,
    ttl: AtomicU32,
}

/// The kernel's own deadline on a connect (`devip/proto.rs`:
/// `TCP_CONNECT_TIMEOUT_MS`): a longer one asked for is kept by
/// construction, and a shorter one cannot be.
const CONNECT_DEADLINE: Duration = Duration::from_secs(120);

/// A stream made from a conversation's ctl — a clone's, or the one the
/// listen open hands back.  The ctl's descriptor goes when this returns:
/// the data file holds the conversation from then, and on a failure the
/// conversation goes with it.
fn stream(tree: Tree, ctl: usize) -> io::Result<TcpStream> {
    let made = (|| {
        let conv = conversation(ctl)?;
        let local = address(tree, Protocol::Tcp, conv, false)?;
        let peer = address(tree, Protocol::Tcp, conv, true)?;
        let path = name(tree, Protocol::Tcp, Some(conv), b"data");
        let fd = cvt(raw::open(&path.bytes[..path.len], raw::ORDWR))?;
        Ok(TcpStream { fd, conv, tree, local, peer, ttl: AtomicU32::new(MAX_TTL) })
    })();
    let _ = raw::close(ctl);
    made
}

impl TcpStream {
    pub fn connect<A: ToSocketAddrs>(addr: A) -> io::Result<TcpStream> {
        each_addr(addr, |addr| dial(*addr))
    }

    pub fn connect_timeout(addr: &SocketAddr, timeout: Duration) -> io::Result<TcpStream> {
        if timeout < CONNECT_DEADLINE {
            return refused(
                "r9's connect has the kernel's own deadline, 120 s: a shorter one is not built",
            );
        }
        dial(*addr)
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        if timeout.is_some() {
            return refused(NO_TIMEOUT);
        }
        Ok(())
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        if timeout.is_some() {
            return refused(NO_TIMEOUT);
        }
        Ok(())
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn peek(&self, _buf: &mut [u8]) -> io::Result<usize> {
        refused(NO_PEEK)
    }

    pub fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        cvt(raw::pread(self.fd, buf, raw::STREAM))
    }

    pub fn read_buf(&self, cursor: BorrowedCursor<'_>) -> io::Result<()> {
        crate::io::default_read_buf(|buf| self.read(buf), cursor)
    }

    pub fn read_vectored(&self, bufs: &mut [IoSliceMut<'_>]) -> io::Result<usize> {
        // The kernel takes one buffer a call.
        crate::io::default_read_vectored(|buf| self.read(buf), bufs)
    }

    pub fn is_read_vectored(&self) -> bool {
        false
    }

    pub fn write(&self, buf: &[u8]) -> io::Result<usize> {
        cvt(raw::pwrite(self.fd, buf, raw::STREAM))
    }

    pub fn write_vectored(&self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        // The kernel takes one buffer a call.
        crate::io::default_write_vectored(|buf| self.write(buf), bufs)
    }

    pub fn is_write_vectored(&self) -> bool {
        false
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.peer)
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    pub fn shutdown(&self, shutdown: Shutdown) -> io::Result<()> {
        match shutdown {
            // The FIN, after what was queued.
            Shutdown::Write => verb(self.tree, Protocol::Tcp, self.conv, b"close"),
            // The reset.
            Shutdown::Both => verb(self.tree, Protocol::Tcp, self.conv, b"hangup"),
            Shutdown::Read => {
                refused("r9's conversations cannot shut their read half alone: `close` ends both")
            }
        }
    }

    pub fn duplicate(&self) -> io::Result<TcpStream> {
        let fd = cvt(raw::dup(self.fd, -1))?;
        Ok(TcpStream {
            fd,
            conv: self.conv,
            tree: self.tree,
            local: self.local,
            peer: self.peer,
            ttl: AtomicU32::new(self.ttl.load(Relaxed)),
        })
    }

    /// The kernel's close lingers on nothing: the FIN goes from the
    /// kernel after the descriptor is gone.
    pub fn set_linger(&self, linger: Option<Duration>) -> io::Result<()> {
        if linger.is_some() {
            return refused("r9's close lingers on nothing: the kernel finishes it");
        }
        Ok(())
    }

    pub fn linger(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
        if nodelay {
            // Already so: the kernel sends at once.
            Ok(())
        } else {
            refused("r9's TCP is built without Nagle's algorithm, and stays so")
        }
    }

    pub fn nodelay(&self) -> io::Result<bool> {
        Ok(true)
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        check_ttl(ttl)?;
        let mut text = Text::new();
        let _ = write!(text, "ttl {ttl}");
        verb(self.tree, Protocol::Tcp, self.conv, text.as_slice())?;
        self.ttl.store(ttl, Relaxed);
        Ok(())
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(self.ttl.load(Relaxed))
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        // The kernel's words come with the read or the write that failed;
        // nothing waits behind them.
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking { refused(NO_NONBLOCKING) } else { Ok(()) }
    }
}

/// One address's dial: a conversation cloned, `connect <ip>!<port>`
/// written — the write answers when the handshake does — and the stream
/// made from it.  The ctl's descriptor is closed once, wherever this
/// ends: a failed dial closes its conversation with it.
fn dial(addr: SocketAddr) -> io::Result<TcpStream> {
    let (ctl, tree) = cloned(Protocol::Tcp)?;
    let mut text = Text::new();
    let _ = write!(text, "connect {}!{}", addr.ip(), addr.port());
    match ctl_write(ctl, text.as_slice()) {
        // From here the stream's to close.
        Ok(()) => stream(tree, ctl),
        Err(err) => {
            let _ = raw::close(ctl);
            Err(err)
        }
    }
}

impl fmt::Debug for TcpStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpStream").field("addr", &self.local).field("peer", &self.peer).finish()
    }
}

impl Drop for TcpStream {
    fn drop(&mut self) {
        let _ = raw::close(self.fd);
    }
}

/// A TCP listener: the announced conversation's ctl.
pub struct TcpListener {
    ctl: usize,
    conv: usize,
    tree: Tree,
    local: SocketAddr,
    ttl: AtomicU32,
}

/// One address's listener: a conversation cloned and announced.  A failed
/// one closes its conversation.
fn listener_at(addr: SocketAddr) -> io::Result<TcpListener> {
    let (ctl, tree) = cloned(Protocol::Tcp)?;
    let made = (|| {
        let conv = conversation(ctl)?;
        let mut text = Text::new();
        announce(addr, &mut text)?;
        ctl_write(ctl, text.as_slice())?;
        let local = address(tree, Protocol::Tcp, conv, false)?;
        // Any address is `::` to the kernel; the one asked for is the answer.
        let local = if addr.ip().is_unspecified() {
            SocketAddr::new(addr.ip(), local.port())
        } else {
            local
        };
        Ok(TcpListener { ctl, conv, tree, local, ttl: AtomicU32::new(MAX_TTL) })
    })();
    if let Err(err) = made {
        let _ = raw::close(ctl);
        return Err(err);
    }
    made
}

impl TcpListener {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<TcpListener> {
        each_addr(addr, |addr| listener_at(*addr))
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    pub fn accept(&self) -> io::Result<(TcpStream, SocketAddr)> {
        let path = name(self.tree, Protocol::Tcp, Some(self.conv), b"listen");
        // The open answers when a call comes, with the new conversation's ctl.
        let ctl = cvt(raw::open(&path.bytes[..path.len], raw::ORDWR))?;
        let stream = stream(self.tree, ctl)?;
        let peer = stream.peer;
        Ok((stream, peer))
    }

    pub fn duplicate(&self) -> io::Result<TcpListener> {
        let ctl = cvt(raw::dup(self.ctl, -1))?;
        Ok(TcpListener {
            ctl,
            conv: self.conv,
            tree: self.tree,
            local: self.local,
            ttl: AtomicU32::new(self.ttl.load(Relaxed)),
        })
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        check_ttl(ttl)?;
        let mut text = Text::new();
        let _ = write!(text, "ttl {ttl}");
        ctl_write(self.ctl, text.as_slice())?;
        self.ttl.store(ttl, Relaxed);
        Ok(())
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(self.ttl.load(Relaxed))
    }

    pub fn set_only_v6(&self, only_v6: bool) -> io::Result<()> {
        if only_v6 {
            refused("r9's announce takes every family: a listener cannot take v6 alone")
        } else {
            Ok(())
        }
    }

    pub fn only_v6(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking { refused(NO_NONBLOCKING) } else { Ok(()) }
    }
}

impl fmt::Debug for TcpListener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TcpListener").field("addr", &self.local).finish()
    }
}

impl Drop for TcpListener {
    fn drop(&mut self) {
        // The announced conversation's last descriptor: the pool of its
        // listening sockets goes with it.
        let _ = raw::close(self.ctl);
    }
}

// ---------------------------------------------------------------------------
// UDP
// ---------------------------------------------------------------------------

/// The UDP header the kernel prefixes every datagram of an announced
/// conversation with (`devip/proto.rs`: `synthesize_udphdr`; the donor's
/// `Udphdr`): raddr[16] laddr[16] ifcaddr[16] rport[2] lport[2], the
/// ports big-endian and v4 mapped into 16 bytes.
const HEADER: usize = 52;

/// The v4-mapped prefix of a 16-byte address.
const V4PREFIX: [u8; 12] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff];

/// A datagram of the Ethernet's size, its header beside: what is written
/// and read on the stack.  A larger one takes the heap.
const DATAGRAM: usize = HEADER + 1472;

/// An address into the header's 16 bytes.
fn into16(ip: IpAddr) -> [u8; 16] {
    let mut out = [0u8; 16];
    match ip {
        IpAddr::V4(v4) => {
            out[..12].copy_from_slice(&V4PREFIX);
            out[12..].copy_from_slice(&v4.octets());
        }
        IpAddr::V6(v6) => out.copy_from_slice(&v6.octets()),
    }
    out
}

/// An address out of the header's 16 bytes.
fn from16(bytes: &[u8; 16]) -> IpAddr {
    if bytes[..12] == V4PREFIX {
        IpAddr::V4(Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]))
    } else {
        IpAddr::V6(Ipv6Addr::from(*bytes))
    }
}

/// A UDP socket: the announced conversation's data file, in headers mode.
pub struct UdpSocket {
    fd: usize,
    conv: usize,
    tree: Tree,
    local: SocketAddr,
    ttl: AtomicU32,
    /// The connected destination when there is one: its address's 16
    /// bytes in two words, then its family in the high half of a word and
    /// its port in the low — a family of 0 is no destination.
    peer: [AtomicU64; 2],
    family_port: AtomicU32,
}

/// One address's socket: a conversation cloned, announced and put in
/// headers mode.  A failed one closes its conversation.
fn udp_at(addr: SocketAddr) -> io::Result<UdpSocket> {
    let (ctl, tree) = cloned(Protocol::Udp)?;
    let made = (|| {
        let conv = conversation(ctl)?;
        let mut text = Text::new();
        announce(addr, &mut text)?;
        ctl_write(ctl, text.as_slice())?;
        ctl_write(ctl, b"headers")?;
        let local = address(tree, Protocol::Udp, conv, false)?;
        // Any address is `::` to the kernel; the one asked for is the answer.
        let local = if addr.ip().is_unspecified() {
            SocketAddr::new(addr.ip(), local.port())
        } else {
            local
        };
        let path = name(tree, Protocol::Udp, Some(conv), b"data");
        let fd = cvt(raw::open(&path.bytes[..path.len], raw::ORDWR))?;
        Ok(UdpSocket {
            fd,
            conv,
            tree,
            local,
            ttl: AtomicU32::new(MAX_TTL),
            peer: [AtomicU64::new(0), AtomicU64::new(0)],
            family_port: AtomicU32::new(0),
        })
    })();
    let _ = raw::close(ctl);
    made
}

impl UdpSocket {
    pub fn bind<A: ToSocketAddrs>(addr: A) -> io::Result<UdpSocket> {
        each_addr(addr, |addr| udp_at(*addr))
    }

    /// The connected destination, or that there is none.
    fn destination(&self) -> io::Result<SocketAddr> {
        // The word that names the address is read first, and acquires it.
        let family_port = self.family_port.load(Acquire);
        let port = (family_port & 0xffff) as u16;
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&self.peer[0].load(Relaxed).to_be_bytes());
        bytes[8..].copy_from_slice(&self.peer[1].load(Relaxed).to_be_bytes());
        match family_port >> 16 {
            4 => Ok(SocketAddr::V4(SocketAddrV4::new(
                Ipv4Addr::new(bytes[12], bytes[13], bytes[14], bytes[15]),
                port,
            ))),
            6 => Ok(SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::from(bytes), port, 0, 0))),
            _ => Err(io::const_error!(io::ErrorKind::NotConnected, "not connected")),
        }
    }

    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.destination()
    }

    pub fn socket_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.local)
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let want = buf.len().checked_add(HEADER).ok_or_else(|| {
            io::const_error!(io::ErrorKind::InvalidInput, "a buffer past the kernel's longest read")
        })?;
        let mut stack = [0u8; DATAGRAM];
        let mut heap;
        let datagram: &mut [u8] = if want <= stack.len() {
            &mut stack[..want]
        } else {
            heap = vec![0u8; want];
            &mut heap[..]
        };
        let n = cvt(raw::pread(self.fd, datagram, raw::STREAM))?;
        if n < HEADER {
            return Err(io::const_error!(
                io::ErrorKind::InvalidData,
                "a datagram without its header"
            ));
        }
        let mut raddr = [0u8; 16];
        raddr.copy_from_slice(&datagram[..16]);
        let rport = u16::from_be_bytes([datagram[48], datagram[49]]);
        let payload = n - HEADER;
        buf[..payload].copy_from_slice(&datagram[HEADER..n]);
        Ok((payload, SocketAddr::new(from16(&raddr), rport)))
    }

    pub fn peek_from(&self, _buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        refused(NO_PEEK)
    }

    pub fn send_to(&self, buf: &[u8], addr: &SocketAddr) -> io::Result<usize> {
        let want = buf.len().checked_add(HEADER).ok_or_else(|| {
            io::const_error!(
                io::ErrorKind::InvalidInput,
                "a datagram past the kernel's longest write"
            )
        })?;
        let mut header = [0u8; HEADER];
        header[..16].copy_from_slice(&into16(addr.ip()));
        header[48..50].copy_from_slice(&addr.port().to_be_bytes());
        // The local address and port are the kernel's to fill: the ones the
        // conversation was announced with.
        if want <= DATAGRAM {
            let mut datagram = [0u8; DATAGRAM];
            datagram[..HEADER].copy_from_slice(&header);
            datagram[HEADER..want].copy_from_slice(buf);
            cvt(raw::pwrite(self.fd, &datagram[..want], raw::STREAM))?;
        } else {
            let mut datagram = Vec::with_capacity(want);
            datagram.extend_from_slice(&header);
            datagram.extend_from_slice(buf);
            cvt(raw::pwrite(self.fd, &datagram, raw::STREAM))?;
        }
        Ok(buf.len())
    }

    pub fn duplicate(&self) -> io::Result<UdpSocket> {
        let fd = cvt(raw::dup(self.fd, -1))?;
        Ok(UdpSocket {
            fd,
            conv: self.conv,
            tree: self.tree,
            local: self.local,
            ttl: AtomicU32::new(self.ttl.load(Relaxed)),
            peer: [
                AtomicU64::new(self.peer[0].load(Relaxed)),
                AtomicU64::new(self.peer[1].load(Relaxed)),
            ],
            family_port: AtomicU32::new(self.family_port.load(Relaxed)),
        })
    }

    pub fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        if timeout.is_some() {
            return refused(NO_TIMEOUT);
        }
        Ok(())
    }

    pub fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        if timeout.is_some() {
            return refused(NO_TIMEOUT);
        }
        Ok(())
    }

    pub fn read_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn write_timeout(&self) -> io::Result<Option<Duration>> {
        Ok(None)
    }

    pub fn set_broadcast(&self, broadcast: bool) -> io::Result<()> {
        if broadcast { refused("r9's conversations have no broadcast knob") } else { Ok(()) }
    }

    pub fn broadcast(&self) -> io::Result<bool> {
        Ok(false)
    }

    pub fn set_multicast_loop_v4(&self, _val: bool) -> io::Result<()> {
        refused("r9's conversations have no multicast knobs")
    }

    pub fn multicast_loop_v4(&self) -> io::Result<bool> {
        refused("r9's conversations have no multicast knobs")
    }

    pub fn set_multicast_ttl_v4(&self, _val: u32) -> io::Result<()> {
        refused("r9's conversations have no multicast knobs")
    }

    pub fn multicast_ttl_v4(&self) -> io::Result<u32> {
        refused("r9's conversations have no multicast knobs")
    }

    pub fn set_multicast_loop_v6(&self, _val: bool) -> io::Result<()> {
        refused("r9's conversations have no multicast knobs")
    }

    pub fn multicast_loop_v6(&self) -> io::Result<bool> {
        refused("r9's conversations have no multicast knobs")
    }

    pub fn join_multicast_v4(
        &self,
        _multiaddr: &Ipv4Addr,
        _interface: &Ipv4Addr,
    ) -> io::Result<()> {
        refused(
            "r9 records a membership on a conversation connected to its group, not on a bound one",
        )
    }

    pub fn join_multicast_v6(&self, _multiaddr: &Ipv6Addr, _interface: u32) -> io::Result<()> {
        refused(
            "r9 records a membership on a conversation connected to its group, not on a bound one",
        )
    }

    pub fn leave_multicast_v4(
        &self,
        _multiaddr: &Ipv4Addr,
        _interface: &Ipv4Addr,
    ) -> io::Result<()> {
        refused(
            "r9 records a membership on a conversation connected to its group, not on a bound one",
        )
    }

    pub fn leave_multicast_v6(&self, _multiaddr: &Ipv6Addr, _interface: u32) -> io::Result<()> {
        refused(
            "r9 records a membership on a conversation connected to its group, not on a bound one",
        )
    }

    pub fn set_ttl(&self, ttl: u32) -> io::Result<()> {
        check_ttl(ttl)?;
        let mut text = Text::new();
        let _ = write!(text, "ttl {ttl}");
        verb(self.tree, Protocol::Udp, self.conv, text.as_slice())?;
        self.ttl.store(ttl, Relaxed);
        Ok(())
    }

    pub fn ttl(&self) -> io::Result<u32> {
        Ok(self.ttl.load(Relaxed))
    }

    pub fn take_error(&self) -> io::Result<Option<io::Error>> {
        Ok(None)
    }

    pub fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking { refused(NO_NONBLOCKING) } else { Ok(()) }
    }

    pub fn recv(&self, buf: &mut [u8]) -> io::Result<usize> {
        let peer = self.destination()?;
        // Another sender's datagram is not this socket's: dropped, as the
        // kernel would have.
        loop {
            let (n, from) = self.recv_from(buf)?;
            if from == peer {
                return Ok(n);
            }
        }
    }

    pub fn peek(&self, _buf: &mut [u8]) -> io::Result<usize> {
        refused(NO_PEEK)
    }

    pub fn send(&self, buf: &[u8]) -> io::Result<usize> {
        self.send_to(buf, &self.destination()?)
    }

    pub fn connect<A: ToSocketAddrs>(&self, addr: A) -> io::Result<()> {
        let addr = addr.to_socket_addrs()?.next().ok_or_else(|| {
            io::const_error!(io::ErrorKind::InvalidInput, "could not resolve to any address")
        })?;
        let bytes = into16(addr.ip());
        // The address first and the word that names it last: a reader that
        // sees the new word sees the new address.
        self.peer[0].store(u64::from_be_bytes(bytes[..8].try_into().unwrap()), Relaxed);
        self.peer[1].store(u64::from_be_bytes(bytes[8..].try_into().unwrap()), Relaxed);
        let family = match addr {
            SocketAddr::V4(_) => 4u32,
            SocketAddr::V6(_) => 6u32,
        };
        self.family_port.store((family << 16) | u32::from(addr.port()), Release);
        Ok(())
    }
}

impl fmt::Debug for UdpSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UdpSocket")
            .field("addr", &self.local)
            .field("peer", &self.destination().ok())
            .finish()
    }
}

impl Drop for UdpSocket {
    fn drop(&mut self) {
        let _ = raw::close(self.fd);
    }
}

// A socket's descriptor as `std::os::fd` has it: the
// conversation's data file for a stream and a UDP socket, its ctl for a
// listener — borrowed and raw, and no more.  A conversation keeps more than
// its descriptor (the number, the tree, the addresses), so the conversions
// from and to `OwnedFd` are not offered for these (`os/fd/owned.rs`).
impl AsFd for TcpStream {
    #[inline]
    fn as_fd(&self) -> BorrowedFd<'_> {
        rt::borrowed(self, self.fd)
    }
}

impl AsRawFd for TcpStream {
    #[inline]
    fn as_raw_fd(&self) -> RawFd {
        self.fd as RawFd
    }
}

impl AsFd for TcpListener {
    #[inline]
    fn as_fd(&self) -> BorrowedFd<'_> {
        rt::borrowed(self, self.ctl)
    }
}

impl AsRawFd for TcpListener {
    #[inline]
    fn as_raw_fd(&self) -> RawFd {
        self.ctl as RawFd
    }
}

impl AsFd for UdpSocket {
    #[inline]
    fn as_fd(&self) -> BorrowedFd<'_> {
        rt::borrowed(self, self.fd)
    }
}

impl AsRawFd for UdpSocket {
    #[inline]
    fn as_raw_fd(&self) -> RawFd {
        self.fd as RawFd
    }
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

pub type LookupHost = crate::vec::IntoIter<SocketAddr>;

/// `csdial`'s translation: `tcp!host!port` written to `/net/cs` at offset
/// 0, the answer read to its end, each record an address; cs's refusal is
/// the lookup's, in its words.  With no `/net/cs` the host is the literal
/// the kernel would take (dial.c: "no connection server, don't
/// translate").  A literal Rust parses never comes here.
pub fn lookup_host(host: &str, port: u16) -> io::Result<LookupHost> {
    let fd = raw::open(cs::PATH, raw::ORDWR);
    if fd < 0 {
        return match cs::literal(host) {
            Some(ip) => Ok(vec![SocketAddr::new(ip, port)].into_iter()),
            None => Err(io::const_error!(
                io::ErrorKind::NotFound,
                "no /net/cs to translate the name: give a literal address"
            )),
        };
    }
    let fd = fd as usize;
    let answered = (|| {
        cvt(raw::pwrite(fd, &cs::request(host, port), 0))?;
        let mut reply = crate::vec::Vec::new();
        let mut buf = [0u8; 512];
        let mut offset = 0;
        while reply.len() < cs::REPLY_MAX {
            let n = cvt(raw::pread(fd, &mut buf, offset))?;
            if n == 0 {
                break;
            }
            offset += n;
            reply.extend_from_slice(&buf[..n]);
            // The donor's cs answers a record a read, unterminated.
            if n < buf.len() && buf[n - 1] != b'\n' {
                reply.push(b'\n');
            }
        }
        let addrs = cs::translations(&reply);
        if addrs.is_empty() {
            return Err(io::const_error!(io::ErrorKind::NotFound, "cs: can't translate address"));
        }
        Ok(addrs.into_iter())
    })();
    let _ = raw::close(fd);
    answered
}
