//! Harvey `sam/mesg.h`: the host/terminal protocol shared by sam and samterm.
//!
//! Every message is a type byte, a little-endian 16-bit count and `count`
//! data bytes.  Shorts are 2 bytes, longs 4 and vlongs 8, all little-endian.
//! `Hsetsnarf`, `Hplumb` and `Tsetsnarf` carry their text raw after the
//! message, outside the count.

/// VERSION 1 introduces plumbing; 2 increases SNARFSIZE from 4096 to 32000.
pub const VERSION: i32 = 2;
/// Largest piece of text sent to the terminal.
pub const TBLOCKSIZE: usize = 512;
/// ... including protocol header stuff.
pub const DATASIZE: usize = crate::utf::UTFMAX * TBLOCKSIZE + 30;
/// Maximum length of an exchanged snarf buffer; must fit in 15 bits.
pub const SNARFSIZE: usize = 32000;
pub const HSIZE: usize = 3;

macro_rules! mesgs {
    ($name:ident { $($v:ident),* $(,)? }) => {
        #[derive(Copy, Clone, Debug, Eq, PartialEq)]
        #[repr(u8)]
        pub enum $name { $($v),* }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),*];
            pub fn from_u8(b: u8) -> Option<Self> {
                Self::ALL.get(b as usize).copied()
            }
            pub fn name(self) -> &'static str {
                match self { $($name::$v => stringify!($v)),* }
            }
        }
    };
}

mesgs!(Tmesg {
    Tversion,
    Tstartcmdfile,
    Tcheck,
    Trequest,
    Torigin,
    Tstartfile,
    Tworkfile,
    Ttype,
    Tcut,
    Tpaste,
    Tsnarf,
    Tstartnewfile,
    Twrite,
    Tclose,
    Tlook,
    Tsearch,
    Tsend,
    Tdclick,
    Tstartsnarf,
    Tsetsnarf,
    Tack,
    Texit,
    Tplumb,
});

mesgs!(Hmesg {
    Hversion,
    Hbindname,
    Hcurrent,
    Hnewname,
    Hmovname,
    Hgrow,
    Hcheck0,
    Hcheck,
    Hunlock,
    Hdata,
    Horigin,
    Hunlockfile,
    Hsetdot,
    Hgrowdata,
    Hmoveto,
    Hclean,
    Hdirty,
    Hcut,
    Hsetpat,
    Hdelname,
    Hclose,
    Hsetsnarf,
    Hsnarflen,
    Hack,
    Hexit,
    Hplumb,
});

/// One message being built: `outstart` .. `outsend`.
#[derive(Clone, Debug, Default)]
pub struct Out {
    pub buf: Vec<u8>,
}

impl Out {
    pub fn start(type_: u8) -> Self {
        Self { buf: vec![type_, 0, 0] }
    }
    pub fn short(mut self, s: i64) -> Self {
        self.buf.push(s as u8);
        self.buf.push((s >> 8) as u8);
        self
    }
    pub fn long(mut self, l: i64) -> Self {
        for i in 0..4 {
            self.buf.push((l >> (8 * i)) as u8);
        }
        self
    }
    pub fn vlong(mut self, v: i64) -> Self {
        for i in 0..8 {
            self.buf.push((v >> (8 * i)) as u8);
        }
        self
    }
    pub fn bytes(mut self, b: &[u8]) -> Self {
        self.buf.extend_from_slice(b);
        self
    }
    /// Fill in the count; the finished message.
    pub fn finish(mut self) -> Vec<u8> {
        let n = self.buf.len() - HSIZE;
        self.buf[1] = n as u8;
        self.buf[2] = (n >> 8) as u8;
        self.buf
    }
}

pub fn inshort(d: &[u8], n: usize) -> i64 {
    (b(d, n) | (b(d, n + 1) << 8)) as i64
}

/// Harvey's `inlong`: the top byte sign-extends through `int`.
pub fn inlong(d: &[u8], n: usize) -> i64 {
    let v = b(d, n) | (b(d, n + 1) << 8) | (b(d, n + 2) << 16) | (b(d, n + 3) << 24);
    v as i32 as i64
}

/// samterm's `inlong`: the top byte goes through `long`, so no sign.
pub fn inlong_term(d: &[u8], n: usize) -> i64 {
    (b(d, n) as i64)
        | (b(d, n + 1) as i64) << 8
        | (b(d, n + 2) as i64) << 16
        | (b(d, n + 3) as i64) << 24
}

pub fn invlong(d: &[u8], n: usize) -> i64 {
    let mut v: u64 = 0;
    for i in (0..8).rev() {
        v = (v << 8) | b(d, n + i) as u64;
    }
    v as i64
}

fn b(d: &[u8], n: usize) -> u32 {
    d.get(n).copied().unwrap_or(0) as u32
}

/// The `rcv` state machine of both ends: bytes in, whole messages out.
#[derive(Clone, Debug, Default)]
pub struct Reader {
    state: u8,
    type_: u8,
    count: usize,
    data: Vec<u8>,
}

/// One received message: its type byte and its data.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Msg {
    pub type_: u8,
    pub data: Vec<u8>,
}

impl Reader {
    /// Feed one byte; a complete message comes back, or `Err(count)` when the
    /// count exceeds DATASIZE (the state is reset, as samterm does).
    pub fn push(&mut self, c: u8) -> Result<Option<Msg>, usize> {
        match self.state {
            0 => {
                self.type_ = c;
                self.state = 1;
            }
            1 => {
                self.count = c as usize;
                self.state = 2;
            }
            _ if self.state == 2 => {
                self.count |= (c as usize) << 8;
                self.data.clear();
                if self.count > DATASIZE {
                    self.state = 0;
                    return Err(self.count);
                }
                if self.count == 0 {
                    self.state = 0;
                    return Ok(Some(Msg { type_: self.type_, data: Vec::new() }));
                }
                self.state = 3;
            }
            _ => {
                self.data.push(c);
                if self.data.len() == self.count {
                    self.state = 0;
                    self.count = 0;
                    return Ok(Some(Msg {
                        type_: self.type_,
                        data: std::mem::take(&mut self.data),
                    }));
                }
            }
        }
        Ok(None)
    }

    pub fn idle(&self) -> bool {
        self.state == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbering_matches_harvey() {
        assert_eq!(Tmesg::Tplumb as u8, 22);
        assert_eq!(Hmesg::Hplumb as u8, 25);
        assert_eq!(Hmesg::Hgrowdata as u8, 13);
        assert_eq!(Tmesg::from_u8(7), Some(Tmesg::Ttype));
        assert_eq!(Tmesg::from_u8(23), None);
        assert_eq!(DATASIZE, 2078);
    }

    #[test]
    fn framing_round_trips() {
        let m = Out::start(Hmesg::Hgrow as u8).short(3).long(70000).long(-1).finish();
        assert_eq!(m, vec![5, 10, 0, 3, 0, 0x70, 0x11, 1, 0, 0xFF, 0xFF, 0xFF, 0xFF]);
        let mut r = Reader::default();
        let mut got = None;
        for &c in &m {
            if let Some(msg) = r.push(c).unwrap() {
                got = Some(msg);
            }
        }
        let msg = got.unwrap();
        assert_eq!(msg.type_, 5);
        assert_eq!(inshort(&msg.data, 0), 3);
        assert_eq!(inlong(&msg.data, 2), 70000);
        assert_eq!(inlong(&msg.data, 6), -1);
        let v = Out::start(0).vlong(0x0102030405060708).finish();
        assert_eq!(invlong(&v[3..], 0), 0x0102030405060708);
        assert_eq!(r.push(0).unwrap(), None);
        assert_eq!(r.push(0).unwrap(), None);
        assert_eq!(r.push(0).unwrap(), Some(Msg { type_: 0, data: vec![] }));
        let _ = r.push(1);
        let _ = r.push(0xFF);
        assert_eq!(r.push(0xFF), Err(0xFFFF));
        assert!(r.idle());
    }

    #[test]
    fn terminal_messages_frame_as_samterm_sends_them() {
        // outTslS(Ttype, tag, p0, runes): the text goes NUL-terminated.
        let m = Out::start(Tmesg::Ttype as u8).short(1).long(5).bytes("hé\0".as_bytes()).finish();
        assert_eq!(m, vec![7, 10, 0, 1, 0, 5, 0, 0, 0, b'h', 0xC3, 0xA9, 0]);
        let t = Out::start(Tmesg::Tstartcmdfile as u8).vlong(0).finish();
        assert_eq!(t.len(), 11);
        assert_eq!(&t[..3], &[1, 8, 0]);
        let r = Out::start(Tmesg::Trequest as u8).short(2).long(100).short(512).finish();
        assert_eq!(inshort(&r[3..], 0), 2);
        assert_eq!(inlong(&r[3..], 2), 100);
        assert_eq!(inshort(&r[3..], 6), 512);
        assert_eq!(inlong(&[0, 0, 0, 0x80], 0), -0x8000_0000);
        assert_eq!(inlong_term(&[0, 0, 0, 0x80], 0), 0x8000_0000);
    }
}
