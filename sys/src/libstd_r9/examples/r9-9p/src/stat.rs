//! The stat record — `convD2M.c` and `convM2D.c` (libc/9sys) in safe
//! Rust, pinned against them as compiled.
//!
//! A record is a 16-bit size that does not count itself, the fixed
//! fields, and four strings — name, uid, gid and muid — each a 16-bit
//! length and its bytes.  [`Stat`] is the donor's `Dir`; [`Stat::decode`]
//! reads a record at a buffer's start and says how many bytes it took
//! (the size field is not consulted, as the donor's does not);
//! [`stat_check`] is `statcheck`, which does consult it: whether a buffer
//! is exactly one whole record.  As with a message, what the wire cannot
//! count in sixteen bits is refused, where the donor would cut it.

use super::fcall::{
    Cursor, MAX_STRING, Qid, Target, put_i64, put_qid, put_string, put_u16, put_u32,
};

/// `STATFIXLEN`: the fixed part of a record, the 16-bit size among it.
pub const STAT_FIXED_LEN: usize = 49;

/// `DMDIR`: the mode bit of a directory.
pub const DMDIR: u32 = 0x8000_0000;
/// `DMAPPEND`: an append-only file.
pub const DMAPPEND: u32 = 0x4000_0000;
/// `DMEXCL`: a file open by one at a time.
pub const DMEXCL: u32 = 0x2000_0000;
/// `DMTMP`: a file not backed up.
pub const DMTMP: u32 = 0x0400_0000;
/// `DMREAD`: read permission.
pub const DMREAD: u32 = 0o4;
/// `DMWRITE`: write permission.
pub const DMWRITE: u32 = 0o2;
/// `DMEXEC`: execute permission.
pub const DMEXEC: u32 = 0o1;

/// One stat record: `stat(5)`'s directory entry, the donor's `Dir`.
///
/// In a `Twstat` every field is a new value, save those a client does
/// not mean to change: "zero-length strings for text values and the
/// maximum unsigned value of appropriate size for integral values" —
/// `stat(5)`'s "don't touch" values.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Stat {
    /// The file server's type: zero for most, `0xffff` to keep it in a wstat.
    pub r#type: u16,
    /// The server's subtype of the type.
    pub dev: u32,
    /// The file's qid.
    pub qid: Qid,
    /// The mode word: the permission bits, `DMDIR`, `DMAPPEND`…
    pub mode: u32,
    /// The last read, in seconds.
    pub atime: u32,
    /// The last write, in seconds.
    pub mtime: u32,
    /// The length in bytes.
    pub length: i64,
    /// The last element of the path.
    pub name: Vec<u8>,
    /// The owner.
    pub uid: Vec<u8>,
    /// The group.
    pub gid: Vec<u8>,
    /// The last writer.
    pub muid: Vec<u8>,
}

impl Stat {
    /// `sizeD2M`: how many bytes the record is — or `None` for a record
    /// the wire cannot count: one whose size less its count is over
    /// [`MAX_STRING`] bytes, which is a record whose four strings are over
    /// 65,488 bytes together.
    pub fn encoded_size(&self) -> Option<usize> {
        let mut strings = 0usize;
        for s in [&self.name, &self.uid, &self.gid, &self.muid] {
            strings = strings.checked_add(s.len())?;
        }
        let size = STAT_FIXED_LEN.checked_add(strings)?;
        (size - 2 <= MAX_STRING).then_some(size)
    }

    /// `convD2M`: the record into `out`'s start, and how many bytes it
    /// took — `None` when it does not fit or cannot be counted.  (The
    /// donor, asked for a buffer too small, writes the size and answers
    /// 2, so a caller can learn the room it needs; here that is
    /// [`Stat::encoded_size`], and nothing is written.)
    pub fn encode_into(&self, out: &mut [u8]) -> Option<usize> {
        let size = self.encoded_size()?;
        if size > out.len() {
            return None;
        }
        let mut t = Target::Write { out, p: 0 };
        // The count does not count itself.
        put_u16(&mut t, (size - 2) as u16)?;
        put_u16(&mut t, self.r#type)?;
        put_u32(&mut t, self.dev)?;
        put_qid(&mut t, &self.qid)?;
        put_u32(&mut t, self.mode)?;
        put_u32(&mut t, self.atime)?;
        put_u32(&mut t, self.mtime)?;
        put_i64(&mut t, self.length)?;
        for s in [&self.name, &self.uid, &self.gid, &self.muid] {
            put_string(&mut t, s)?;
        }
        Some(t.len())
    }

    /// The record's bytes — `None` where [`Stat::encoded_size`] is.
    pub fn to_vec(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![0u8; self.encoded_size()?];
        self.encode_into(&mut bytes)?;
        Some(bytes)
    }

    /// `convM2D`: the record at the buffer's start and the bytes it took
    /// — its fields' own sum, the size field unread — or `None` when the
    /// buffer does not hold one.  Bytes after the record are not read.
    pub fn decode(buf: &[u8]) -> Option<(Stat, usize)> {
        if buf.len() < STAT_FIXED_LEN {
            return None;
        }
        let mut c = Cursor { buf, p: 0 };
        // The size is stepped over unread.
        c.u16()?;
        let r#type = c.u16()?;
        let dev = c.u32()?;
        let qid = c.qid()?;
        let mode = c.u32()?;
        let atime = c.u32()?;
        let mtime = c.u32()?;
        let length = c.i64()?;
        let name = c.string()?;
        let uid = c.string()?;
        let gid = c.string()?;
        let muid = c.string()?;
        Some((Stat { r#type, dev, qid, mode, atime, mtime, length, name, uid, gid, muid }, c.p))
    }
}

/// `statcheck`: whether `buf` is exactly one whole record — forty-nine
/// bytes at least, its size field counting the rest, its four strings
/// ending where the buffer does.
pub fn stat_check(buf: &[u8]) -> bool {
    if buf.len() < STAT_FIXED_LEN {
        return false;
    }
    let count = u16::from_le_bytes([buf[0], buf[1]]) as usize;
    if buf.len() != 2 + count {
        return false;
    }
    // The strings begin where the fixed fields end.
    let mut p = STAT_FIXED_LEN - 4 * 2;
    for _ in 0..4 {
        let Some(len) = buf.get(p..p + 2) else {
            return false;
        };
        let n = u16::from_le_bytes([len[0], len[1]]) as usize;
        p += 2 + n;
    }
    p == buf.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn sample() -> Stat {
        Stat {
            r#type: 0,
            dev: 0,
            qid: Qid::new(Qid::QTDIR, 1, 2),
            mode: DMDIR | 0o755,
            atime: 1,
            mtime: 2,
            length: 3,
            name: b"dir".to_vec(),
            uid: b"glenda".to_vec(),
            gid: b"glenda".to_vec(),
            muid: b"glenda".to_vec(),
        }
    }

    #[test]
    fn a_record_is_its_fixed_part_and_its_strings() {
        let stat = sample();
        let bytes = stat.to_vec().unwrap();
        // 49, and 3 + 6 + 6 + 6 bytes of strings.
        assert_eq!(bytes.len(), 49 + 21);
        assert_eq!(stat.encoded_size(), Some(70));
        // The count does not count itself.
        assert_eq!(u16::from_le_bytes([bytes[0], bytes[1]]), 68);
        assert!(stat_check(&bytes));
        let (back, took) = Stat::decode(&bytes).unwrap();
        assert_eq!((back, took), (stat, 70));
        // An empty record is its count, 49 less the two of it, and zeros.
        let empty = Stat::default();
        let count = STAT_FIXED_LEN - 2;
        let mut want = format!("{count:02x}{:02x}", count >> 8);
        want.push_str(&"00".repeat(STAT_FIXED_LEN - 2));
        assert_eq!(hex(&empty.to_vec().unwrap()), want);
        assert_eq!(Stat::decode(&empty.to_vec().unwrap()), Some((Stat::default(), STAT_FIXED_LEN)));
    }

    #[test]
    fn the_size_field_is_checked_once_and_ignored_once() {
        let bytes = sample().to_vec().unwrap();
        for count in [0u16, 1, 67, 69, 0xffff] {
            let mut moved = bytes.clone();
            moved[..2].copy_from_slice(&count.to_le_bytes());
            assert!(!stat_check(&moved), "count {count}");
            // convM2D does not read it: the record is itself.
            let (back, took) = Stat::decode(&moved).unwrap();
            assert_eq!((back.clone(), took), (sample(), 70));
            assert_eq!(back.name, b"dir".to_vec());
        }
    }

    #[test]
    fn statcheck_wants_the_buffer_whole() {
        let bytes = sample().to_vec().unwrap();
        for cut in 0..bytes.len() {
            assert!(!stat_check(&bytes[..cut]), "cut to {cut}");
            assert_eq!(Stat::decode(&bytes[..cut]), None, "decode cut to {cut}");
        }
        // Bytes after the record: not one record; the record still decodes.
        for extra in 1..4 {
            let mut padded = bytes.clone();
            padded.extend(std::iter::repeat_n(0, extra));
            assert!(!stat_check(&padded));
            assert_eq!(Stat::decode(&padded), Some((sample(), 70)));
        }
        // A string's length that reaches past the end.
        let mut long = bytes.clone();
        long[41..43].copy_from_slice(&100u16.to_le_bytes());
        assert!(!stat_check(&long));
        assert_eq!(Stat::decode(&long), None);
    }

    #[test]
    fn strings_keep_their_zero_bytes() {
        let mut stat = sample();
        stat.name = b"a\0b".to_vec();
        let (back, took) = Stat::decode(&stat.to_vec().unwrap()).unwrap();
        assert_eq!(back.name, b"a\0b".to_vec());
        assert_eq!(back.mode, DMDIR | 0o755);
        assert!(back.qid.is_dir());
        assert_eq!((back, took), (stat.clone(), 70));
    }

    #[test]
    fn what_the_wire_cannot_count_is_refused() {
        let mut stat = sample();
        // The other three strings are 18 bytes: the largest record has
        // 65,488 bytes of strings, and is 65,537 bytes.
        let others = stat.uid.len() + stat.gid.len() + stat.muid.len();
        assert_eq!(others, 18);
        stat.name = vec![b'n'; 65_488 - others];
        assert_eq!(stat.encoded_size(), Some(65_537));
        assert!(stat_check(&stat.to_vec().unwrap()));
        assert_eq!(Stat::decode(&stat.to_vec().unwrap()).map(|(_, n)| n), Some(65_537));
        // One byte more: the count would be cut to sixteen bits.
        stat.name.push(b'n');
        assert_eq!(stat.encoded_size(), None);
        assert!(stat.to_vec().is_none());
        assert!(stat.encode_into(&mut vec![0u8; 70_000][..]).is_none());
    }

    #[test]
    fn encoding_into_a_short_buffer_writes_nothing() {
        let bytes = sample().to_vec().unwrap();
        for room in 0..bytes.len() {
            let mut out = vec![0xaa; room];
            assert!(sample().encode_into(&mut out).is_none(), "in {room}");
            assert!(out.iter().all(|&b| b == 0xaa), "in {room} wrote");
        }
        let mut out = vec![0xaa; bytes.len() + 1];
        assert_eq!(sample().encode_into(&mut out), Some(70));
        assert_eq!(&out[..70], &bytes[..]);
    }

    #[test]
    fn fields_take_the_donor_widths() {
        let stat = Stat {
            r#type: 0xffff,
            dev: 0xffff_ffff,
            qid: Qid::new(0xff, 0xffff_ffff, 0xffff_ffff_ffff_ffff),
            mode: 0xffff_ffff,
            atime: 0xffff_ffff,
            mtime: 0xffff_ffff,
            length: -1,
            ..Stat::default()
        };
        let (back, _) = Stat::decode(&stat.to_vec().unwrap()).unwrap();
        assert_eq!(back, stat);
    }
}
