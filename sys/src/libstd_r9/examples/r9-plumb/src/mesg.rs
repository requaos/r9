//! The message format: `mesg.c`'s pack and unpack, attributes, send and
//! receive.
//!
//! The donor's strings are C strings. Every header line, attribute name
//! and value is cut at its first zero byte when packed or unpacked, as
//! `strlen` and `strcpy` cut it; the data is counted, and keeps its zeros.

use std::io::{self, Read, Write};

/// The donor's attribute value buffer (`malloc(4096)` in `quote` and
/// `plumbunpackattr`).
const ATTRBUF: usize = 4096;

/// `plumbrecv`'s first read.
const RECVBUF: usize = 8192;

/// One `name=value` attribute.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plumbattr {
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

impl Plumbattr {
    pub fn new(name: &str, value: &str) -> Plumbattr {
        Plumbattr { name: name.as_bytes().to_vec(), value: value.as_bytes().to_vec() }
    }
}

/// A plumb message (`Plumbmsg`). A field the donor leaves `nil` is empty
/// here: the donor packs `nil` as an empty line, and every unpacked
/// message has all six.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plumbmsg {
    pub src: Vec<u8>,
    pub dst: Vec<u8>,
    pub wdir: Vec<u8>,
    pub r#type: Vec<u8>,
    pub attr: Vec<Plumbattr>,
    pub data: Vec<u8>,
}

impl Plumbmsg {
    /// `plumbsendtext`'s message: type `text`, no attributes.
    pub fn text(src: &str, dst: &str, wdir: &str, data: &[u8]) -> Plumbmsg {
        Plumbmsg {
            src: src.as_bytes().to_vec(),
            dst: dst.as_bytes().to_vec(),
            wdir: wdir.as_bytes().to_vec(),
            r#type: b"text".to_vec(),
            attr: Vec::new(),
            data: data.to_vec(),
        }
    }

    /// `plumblookup(m->attr, name)`.
    pub fn lookup(&self, name: &str) -> Option<&[u8]> {
        lookup(&self.attr, name)
    }
}

/// The bytes before the first zero: what a C string of these bytes is.
fn cstr(s: &[u8]) -> &[u8] {
    match s.iter().position(|&b| b == 0) {
        Some(n) => &s[..n],
        None => s,
    }
}

/// `quote`: a value holding a blank, a tab, a quote or `=` goes in single
/// quotes, a quote doubled, cut where the donor's 4096-byte buffer ends.
fn quote(s: &[u8]) -> Vec<u8> {
    let s = cstr(s);
    if !s.iter().any(|&c| matches!(c, b' ' | b'\'' | b'=' | b'\t')) {
        return s.to_vec();
    }
    let mut t = vec![b'\''];
    let mut chars = s.iter();
    while t.len() < ATTRBUF - 2 {
        let Some(&c) = chars.next() else { break };
        t.push(c);
        if c == b'\'' {
            t.push(c);
        }
    }
    t.push(b'\'');
    t
}

/// `plumbpackattr`: the attributes as one line, blank-separated.
pub fn packattr(attr: &[Plumbattr]) -> Vec<u8> {
    let mut s = Vec::new();
    for a in attr {
        if !s.is_empty() {
            s.push(b' ');
        }
        s.extend_from_slice(cstr(&a.name));
        s.push(b'=');
        s.extend_from_slice(&quote(&a.value));
    }
    s
}

/// `plumblookup`: the first attribute called `name`.
pub fn lookup<'a>(attr: &'a [Plumbattr], name: &str) -> Option<&'a [u8]> {
    attr.iter().find(|a| a.name == name.as_bytes()).map(|a| a.value.as_slice())
}

/// `plumbpack`: the message as plumb(6) text.
pub fn pack(m: &Plumbmsg) -> Vec<u8> {
    let attr = packattr(&m.attr);
    let mut buf = Vec::with_capacity(m.data.len() + 64 + attr.len());
    for line in [&m.src[..], &m.dst, &m.wdir, &m.r#type, &attr] {
        buf.extend_from_slice(cstr(line));
        buf.push(b'\n');
    }
    buf.extend_from_slice(format!("{}\n", m.data.len()).as_bytes());
    buf.extend_from_slice(&m.data);
    buf
}

/// `plumbsend`: the packed message in one write; the bytes written.
pub fn send<W: Write>(fd: &mut W, m: &Plumbmsg) -> io::Result<usize> {
    let buf = pack(m);
    fd.write_all(&buf)?;
    Ok(buf.len())
}

/// `plumbsendtext(fd, src, dst, wdir, data)`.
pub fn sendtext<W: Write>(
    fd: &mut W,
    src: &str,
    dst: &str,
    wdir: &str,
    data: &[u8],
) -> io::Result<usize> {
    send(fd, &Plumbmsg::text(src, dst, wdir, data))
}

/// `plumbline`: the line from `i`, and where the next begins; `None` when
/// no newline ends it.
fn line(buf: &[u8], i: usize) -> Option<(Vec<u8>, usize)> {
    let rest = buf.get(i..)?;
    let n = rest.iter().position(|&b| b == b'\n')?;
    Some((cstr(&rest[..n]).to_vec(), i + n + 1))
}

/// `plumbunpackattr`: `name=value` words up to a newline; a value may be
/// quoted, with a quote doubled inside. A word without `=` ends the list.
pub fn unpackattr(p: &[u8]) -> Vec<Plumbattr> {
    let s = cstr(p);
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut attr = Vec::new();
    let mut i = 0;
    while at(i) != 0 && at(i) != b'\n' {
        while at(i) == b' ' || at(i) == b'\t' {
            i += 1;
        }
        if at(i) == 0 {
            break;
        }
        let mut q = i;
        while at(q) != 0 && at(q) != b'\n' && at(q) != b' ' && at(q) != b'\t' {
            if at(q) == b'=' {
                break;
            }
            q += 1;
        }
        if at(q) != b'=' {
            break;
        }
        let name = s[i..q].to_vec();
        q += 1;
        let mut value = Vec::new();
        let mut quoting = false;
        while at(q) != 0 && at(q) != b'\n' {
            if value.len() >= ATTRBUF {
                break;
            }
            let c = at(q);
            q += 1;
            if quoting {
                if c == b'\'' {
                    if at(q) == b'\'' {
                        q += 1;
                    } else {
                        quoting = false;
                        continue;
                    }
                }
            } else {
                if c == b' ' || c == b'\t' {
                    break;
                }
                if c == b'\'' {
                    quoting = true;
                    continue;
                }
            }
            value.push(c);
        }
        attr.push(Plumbattr { name, value });
        i = q;
    }
    attr
}

/// `plumbaddattr`: `new` after the last of `attr`.
pub fn addattr(attr: &mut Vec<Plumbattr>, new: Vec<Plumbattr>) {
    attr.extend(new);
}

/// `plumbdelattr`: the first attribute called `name` goes; false when
/// there is none. (The donor answers nil then, and its caller's list is
/// lost; the plumber looks the name up first, so never sees it.)
pub fn delattr(attr: &mut Vec<Plumbattr>, name: &str) -> bool {
    match attr.iter().position(|a| a.name == name.as_bytes()) {
        Some(i) => {
            attr.remove(i);
            true
        }
        None => false,
    }
}

/// libc's `atoi` (`atol`): blanks, a sign, then decimal, or octal after a
/// leading 0, or hex after 0x.
pub fn atoi(s: &[u8]) -> i32 {
    let at = |i: usize| s.get(i).copied().unwrap_or(0);
    let mut i = 0;
    let mut n: i64 = 0;
    let mut neg = false;
    while at(i) == b' ' || at(i) == b'\t' {
        i += 1;
    }
    if at(i) == b'-' || at(i) == b'+' {
        neg = at(i) == b'-';
        i += 1;
        while at(i) == b' ' || at(i) == b'\t' {
            i += 1;
        }
    }
    if at(i) == b'0' && at(i + 1) != 0 {
        if at(i + 1) == b'x' || at(i + 1) == b'X' {
            i += 2;
            loop {
                let d = match at(i) {
                    c @ b'0'..=b'9' => c - b'0',
                    c @ b'a'..=b'f' => c - b'a' + 10,
                    c @ b'A'..=b'F' => c - b'A' + 10,
                    _ => break,
                };
                n = n.wrapping_mul(16).wrapping_add(i64::from(d));
                i += 1;
            }
        } else {
            while let c @ b'0'..=b'7' = at(i) {
                n = n.wrapping_mul(8).wrapping_add(i64::from(c - b'0'));
                i += 1;
            }
        }
    } else {
        while let c @ b'0'..=b'9' = at(i) {
            n = n.wrapping_mul(10).wrapping_add(i64::from(c - b'0'));
            i += 1;
        }
    }
    if neg {
        n = n.wrapping_neg();
    }
    n as i32
}

/// `plumbunpackpartial`: the message in `buf`, or `None` and how many
/// bytes more a message whose six lines are whole still needs (0 for one
/// that is malformed, or too long).
pub fn unpackpartial(buf: &[u8]) -> (Option<Plumbmsg>, usize) {
    let mut lines = Vec::with_capacity(6);
    let mut i = 0;
    for _ in 0..6 {
        match line(buf, i) {
            Some((l, next)) => {
                lines.push(l);
                i = next;
            }
            None => return (None, 0),
        }
    }
    let ndata = atoi(&lines[5]);
    let have = buf.len() - i;
    if ndata < 0 || ndata as usize != have {
        let more = if ndata > 0 && ndata as usize > have { ndata as usize - have } else { 0 };
        return (None, more);
    }
    let mut lines = lines.into_iter();
    let mut next = || lines.next().unwrap_or_default();
    let m = Plumbmsg {
        src: next(),
        dst: next(),
        wdir: next(),
        r#type: next(),
        attr: unpackattr(&next()),
        data: buf[i..].to_vec(),
    };
    (Some(m), 0)
}

/// `plumbunpack`.
pub fn unpack(buf: &[u8]) -> Option<Plumbmsg> {
    unpackpartial(buf).0
}

/// `plumbrecv`: one read of up to 8192 bytes, and when the message is
/// longer, a read of exactly the rest.
pub fn recv<R: Read>(fd: &mut R) -> Option<Plumbmsg> {
    let mut buf = vec![0u8; RECVBUF];
    let n = fd.read(&mut buf).ok()?;
    if n == 0 {
        return None;
    }
    buf.truncate(n);
    match unpackpartial(&buf) {
        (Some(m), _) => Some(m),
        (None, more) if more > 0 => {
            let mut rest = vec![0u8; more];
            let mut got = 0;
            while got < more {
                match fd.read(&mut rest[got..]) {
                    Ok(0) | Err(_) => return None,
                    Ok(k) => got += k,
                }
            }
            buf.extend_from_slice(&rest);
            unpack(&buf)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_message_packs_as_six_lines_and_its_data() {
        let mut m = Plumbmsg::text("plumb", "edit", "/usr/glenda", b"/lib/profile");
        m.attr.push(Plumbattr::new("addr", "12"));
        assert_eq!(pack(&m), b"plumb\nedit\n/usr/glenda\ntext\naddr=12\n12\n/lib/profile");
        assert_eq!(unpack(&pack(&m)), Some(m));
    }

    #[test]
    fn values_with_blanks_quotes_or_equals_are_quoted() {
        let attr = vec![
            Plumbattr::new("a", "x y"),
            Plumbattr::new("b", "it's"),
            Plumbattr::new("c", "k=v"),
            Plumbattr::new("d", ""),
        ];
        assert_eq!(packattr(&attr), b"a='x y' b='it''s' c='k=v' d=");
        assert_eq!(unpackattr(&packattr(&attr)), attr);
    }

    #[test]
    fn a_word_without_equals_ends_the_attributes() {
        let attr = unpackattr(b"  a=1\tb='2 3' junk c=4");
        assert_eq!(attr, vec![Plumbattr::new("a", "1"), Plumbattr::new("b", "2 3")]);
    }

    #[test]
    fn a_short_message_says_how_much_more_it_needs() {
        assert_eq!(unpackpartial(b"s\nd\nw\nt\n\n10\nabc").1, 7);
        assert_eq!(unpackpartial(b"s\nd\nw\nt\n\n2\nabc"), (None, 0));
        assert_eq!(unpackpartial(b"s\nd\nw\n"), (None, 0));
    }

    #[test]
    fn atoi_reads_octal_and_hex_as_the_donor_does() {
        assert_eq!(atoi(b"  12x"), 12);
        assert_eq!(atoi(b"012"), 10);
        assert_eq!(atoi(b"0x1f"), 31);
        assert_eq!(atoi(b"- 3"), -3);
        assert_eq!(atoi(b"0"), 0);
    }

    #[test]
    fn recv_reads_the_rest_of_a_long_message() {
        let data = vec![b'x'; 9000];
        let m = Plumbmsg::text("s", "edit", "/", &data);
        let packed = pack(&m);
        let mut cursor = io::Cursor::new(packed);
        assert_eq!(recv(&mut cursor), Some(m));
    }

    #[test]
    fn delattr_takes_the_first_by_name() {
        let mut attr = vec![Plumbattr::new("a", "1"), Plumbattr::new("a", "2")];
        assert!(delattr(&mut attr, "a"));
        assert_eq!(attr, vec![Plumbattr::new("a", "2")]);
        assert!(!delattr(&mut attr, "b"));
        assert_eq!(attr.len(), 1);
    }
}
