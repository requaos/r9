//! The connection server's side of a name lookup: what `dial(2)` writes to
//! `/net/cs` and how it reads the translations back (libc 9sys/dial.c
//! `csdial`), and the literal the kernel takes when there is no `cs`.
//!
//! Plain memory, so it is also compiled on the host, by path, from xtask's
//! `net_cs` test, with `std`'s `crate::vec`, `crate::net` and `crate::io`
//! answered by modules of that test.

#![forbid(unsafe_code)]

use crate::io::ErrorKind;
use crate::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use crate::vec::Vec;

/// The kind of a name left untranslated, with no `/net/cs` or by cs's own
/// refusal: lookup is supported here, so not `Unsupported`; the name was
/// not found, as dial(2) fails with no translation.
pub(super) const UNTRANSLATED: ErrorKind = ErrorKind::NotFound;

/// The connection server, NUL-terminated as `raw::open` takes it.
pub(super) const PATH: &[u8] = b"/net/cs\0";

/// dial.c's `Maxcsreply`: the most of cs's answer that is read.
pub(super) const REPLY_MAX: usize = 64 * 80;

/// The request: `tcp!host!port`, as `csdial` writes `proto!rem`.  A
/// lookup has no protocol of its own, and TCP's and UDP's addresses are
/// one host's.
pub(super) fn request(host: &str, port: u16) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + host.len() + 6);
    out.extend_from_slice(b"tcp!");
    out.extend_from_slice(host.as_bytes());
    out.push(b'!');
    let mut digits = [0u8; 5];
    let mut n = 0;
    let mut p = port;
    loop {
        digits[n] = b'0' + (p % 10) as u8;
        n += 1;
        p /= 10;
        if p == 0 {
            break;
        }
    }
    out.extend(digits[..n].iter().rev());
    out
}

/// Every address of cs's answer, in its order and once each.  The donor
/// answers one record a read, `/net/tcp/clone 135.104.9.78!25`; r9's own
/// `ndb/cs` answered `tcp!135.104.9.78!25` lines, and both are taken.
pub(super) fn translations(reply: &[u8]) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    for line in reply.split(|&b| b == b'\n') {
        if let Some(addr) = translation(line)
            && !out.contains(&addr)
        {
            out.push(addr);
        }
    }
    out
}

/// One record: the clone path, a blank, then `addr!port[!flags]`; or, with
/// no clone path, `net!addr!port`.
fn translation(line: &[u8]) -> Option<SocketAddr> {
    let line = core::str::from_utf8(line).ok()?.trim();
    if line.is_empty() {
        return None;
    }
    let mut fields = match line.split_once(' ') {
        Some((_clone, addr)) => addr.trim().split('!'),
        None => {
            let mut f = line.split('!');
            f.next()?;
            f
        }
    };
    let ip = literal(fields.next()?)?;
    let port = fields.next()?.parse().ok()?;
    Some(SocketAddr::new(ip, port))
}

/// The host as the kernel's `parseip` takes it, untranslated: a v6 text,
/// or one to four decimal components of v4 with a short form's last one
/// spanning the bytes left (`127.1` is `127.0.0.1`).  `dial(2)` with no
/// connection server hands the kernel the literal; what it would refuse
/// is `None`.
pub(super) fn literal(host: &str) -> Option<IpAddr> {
    let host = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')).unwrap_or(host);
    if host.contains(':') {
        let v6: Ipv6Addr = host.parse().ok()?;
        return Some(match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => IpAddr::V6(v6),
        });
    }
    let mut parts = [0u32; 4];
    let mut n = 0;
    for comp in host.split('.') {
        if n == 4 || comp.is_empty() || comp.len() > 10 || !comp.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        parts[n] = comp
            .bytes()
            .fold(0u32, |v, b| v.saturating_mul(10).saturating_add(u32::from(b - b'0')));
        n += 1;
    }
    if n == 0 {
        return None;
    }
    let head = &parts[..n - 1];
    if head.iter().any(|&p| p > 255) {
        return None;
    }
    let tail_bytes = 5 - n;
    let tail = parts[n - 1];
    if tail_bytes < 4 && tail >= 1u32 << (tail_bytes * 8) {
        return None;
    }
    let mut v4 = [0u8; 4];
    for (i, &p) in head.iter().enumerate() {
        v4[i] = p as u8;
    }
    let tb = tail.to_be_bytes();
    v4[4 - tail_bytes..].copy_from_slice(&tb[4 - tail_bytes..]);
    Some(IpAddr::V4(Ipv4Addr::from(v4)))
}
