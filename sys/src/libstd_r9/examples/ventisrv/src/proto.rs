//! The framed Venti RPC wire, r9's dialect: 32-byte BLAKE3 scores.
//!
//! Every message is `size[4] type[1] tag[2] payload`, the size counting the
//! whole message.  The types and their numbers are Plan 9's Venti
//! (`Thello` 2 through `Rsync` 19); the score is the engine's 32-byte
//! BLAKE3 score (STOR-01), not the donor's 20-byte SHA-1:
//!
//! ```text
//! Thello   version[4] uid[4]
//! Rhello   version[4] uid[4]
//! Tread    score[32] type[1] count[4]
//! Rread    type[1] count[4] data[count]
//! Twrite   type[1] count[4] data[count]
//! Rwrite   score[32]
//! Rerror   n[2] ename[n]
//! ```
//!
//! `Tping`, `Rping`, `Tsync`, `Rsync` and `Tgoodbye` carry no payload.
//! Counts are 32 bits so one 64 KiB block is always sayable; the header's
//! 16-bit counts of the donor cannot name 65,536.  Every length is checked
//! against the frame before a slice and every allocation is bounded by
//! [`MAX_BLOCK`], so malformed input is `None`, never a panic.

use std::io::{self, Read, Write};

/// The score's size: BLAKE3's 32 bytes.
pub const SCORE_LEN: usize = 32;
/// The head every message begins with: `size[4] type[1] tag[2]`.
pub const HEADER_LEN: usize = 7;
/// The largest block the store accepts.
pub const MAX_BLOCK: usize = 65_536;
/// The protocol version this server speaks.
pub const VERSION: u32 = 1;
/// The largest frame any message can be: a `Twrite` of one whole block.
pub const MAX_FRAME: usize = HEADER_LEN + 1 + 4 + MAX_BLOCK;
/// The most bytes an error name can carry: a 16-bit length.
pub const MAX_ERROR: usize = 0xffff;

/// A Venti message's type.  A request is even and its reply is the odd
/// number after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Type {
    Thello = 2,
    Rhello = 3,
    Tgoodbye = 4,
    Rerror = 5,
    Tping = 6,
    Rping = 7,
    Tread = 8,
    Rread = 9,
    Twrite = 10,
    Rwrite = 11,
    Tsync = 18,
    Rsync = 19,
}

impl Type {
    /// The type whose wire number is `number`.
    pub fn from_u8(number: u8) -> Option<Type> {
        Some(match number {
            2 => Type::Thello,
            3 => Type::Rhello,
            4 => Type::Tgoodbye,
            5 => Type::Rerror,
            6 => Type::Tping,
            7 => Type::Rping,
            8 => Type::Tread,
            9 => Type::Rread,
            10 => Type::Twrite,
            11 => Type::Rwrite,
            18 => Type::Tsync,
            19 => Type::Rsync,
            _ => return None,
        })
    }

    /// The type's wire number.
    pub fn number(self) -> u8 {
        self as u8
    }

    /// Whether a client sends this type and a server answers it.
    pub fn is_request(self) -> bool {
        self.number().is_multiple_of(2)
    }

    /// The type's name as the protocol spells it.
    pub fn name(self) -> &'static str {
        match self {
            Type::Thello => "Thello",
            Type::Rhello => "Rhello",
            Type::Tgoodbye => "Tgoodbye",
            Type::Rerror => "Rerror",
            Type::Tping => "Tping",
            Type::Rping => "Rping",
            Type::Tread => "Tread",
            Type::Rread => "Rread",
            Type::Twrite => "Twrite",
            Type::Rwrite => "Rwrite",
            Type::Tsync => "Tsync",
            Type::Rsync => "Rsync",
        }
    }
}

/// One Venti message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Thello { tag: u16, version: u32, uid: u32 },
    Rhello { tag: u16, version: u32, uid: u32 },
    Tgoodbye { tag: u16 },
    Rerror { tag: u16, ename: Vec<u8> },
    Tping { tag: u16 },
    Rping { tag: u16 },
    Tread { tag: u16, score: [u8; SCORE_LEN], block_type: u8, count: u32 },
    Rread { tag: u16, block_type: u8, data: Vec<u8> },
    Twrite { tag: u16, block_type: u8, data: Vec<u8> },
    Rwrite { tag: u16, score: [u8; SCORE_LEN] },
    Tsync { tag: u16 },
    Rsync { tag: u16 },
}

/// The reader's place in a frame.
struct Cursor<'a> {
    buf: &'a [u8],
    at: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let bytes = self.buf.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn score(&mut self) -> Option<[u8; SCORE_LEN]> {
        self.take(SCORE_LEN)?.try_into().ok()
    }
}

impl Message {
    /// The message's type.
    pub fn kind(&self) -> Type {
        match self {
            Message::Thello { .. } => Type::Thello,
            Message::Rhello { .. } => Type::Rhello,
            Message::Tgoodbye { .. } => Type::Tgoodbye,
            Message::Rerror { .. } => Type::Rerror,
            Message::Tping { .. } => Type::Tping,
            Message::Rping { .. } => Type::Rping,
            Message::Tread { .. } => Type::Tread,
            Message::Rread { .. } => Type::Rread,
            Message::Twrite { .. } => Type::Twrite,
            Message::Rwrite { .. } => Type::Rwrite,
            Message::Tsync { .. } => Type::Tsync,
            Message::Rsync { .. } => Type::Rsync,
        }
    }

    /// The message's tag.
    pub fn tag(&self) -> u16 {
        match self {
            Message::Thello { tag, .. }
            | Message::Rhello { tag, .. }
            | Message::Tgoodbye { tag }
            | Message::Rerror { tag, .. }
            | Message::Tping { tag }
            | Message::Rping { tag }
            | Message::Tread { tag, .. }
            | Message::Rread { tag, .. }
            | Message::Twrite { tag, .. }
            | Message::Rwrite { tag, .. }
            | Message::Tsync { tag }
            | Message::Rsync { tag } => *tag,
        }
    }

    /// Sets the message's tag.
    pub fn set_tag(&mut self, new: u16) {
        *match self {
            Message::Thello { tag, .. }
            | Message::Rhello { tag, .. }
            | Message::Tgoodbye { tag }
            | Message::Rerror { tag, .. }
            | Message::Tping { tag }
            | Message::Rping { tag }
            | Message::Tread { tag, .. }
            | Message::Rread { tag, .. }
            | Message::Twrite { tag, .. }
            | Message::Rwrite { tag, .. }
            | Message::Tsync { tag }
            | Message::Rsync { tag } => tag,
        } = new;
    }

    /// The message's size on the wire, or `None` where the wire cannot say
    /// it: an error name over 65,535 bytes, a data block over 65,536, or a
    /// message over 32 bits.
    pub fn encoded_size(&self) -> Option<usize> {
        let payload = match self {
            Message::Thello { .. } | Message::Rhello { .. } => 8,
            Message::Rerror { ename, .. } => {
                if ename.len() > MAX_ERROR {
                    return None;
                }
                2 + ename.len()
            }
            Message::Tread { .. } => SCORE_LEN + 1 + 4,
            Message::Rread { data, .. } | Message::Twrite { data, .. } => {
                if data.len() > MAX_BLOCK {
                    return None;
                }
                1 + 4 + data.len()
            }
            Message::Rwrite { .. } => SCORE_LEN,
            Message::Tgoodbye { .. }
            | Message::Tping { .. }
            | Message::Rping { .. }
            | Message::Tsync { .. }
            | Message::Rsync { .. } => 0,
        };
        let size = HEADER_LEN.checked_add(payload)?;
        u32::try_from(size).ok().map(|_| size)
    }

    /// The message's bytes, or `None` where [`Message::encoded_size`] is.
    pub fn to_vec(&self) -> Option<Vec<u8>> {
        let size = self.encoded_size()?;
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&(size as u32).to_le_bytes());
        out.push(self.kind().number());
        out.extend_from_slice(&self.tag().to_le_bytes());
        match self {
            Message::Thello { version, uid, .. } | Message::Rhello { version, uid, .. } => {
                out.extend_from_slice(&version.to_le_bytes());
                out.extend_from_slice(&uid.to_le_bytes());
            }
            Message::Rerror { ename, .. } => {
                out.extend_from_slice(&(ename.len() as u16).to_le_bytes());
                out.extend_from_slice(ename);
            }
            Message::Tread { score, block_type, count, .. } => {
                out.extend_from_slice(score);
                out.push(*block_type);
                out.extend_from_slice(&count.to_le_bytes());
            }
            Message::Rread { block_type, data, .. } => {
                out.push(*block_type);
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            Message::Twrite { block_type, data, .. } => {
                out.push(*block_type);
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            Message::Rwrite { score, .. } => out.extend_from_slice(score),
            Message::Tgoodbye { .. }
            | Message::Tping { .. }
            | Message::Rping { .. }
            | Message::Tsync { .. }
            | Message::Rsync { .. } => {}
        }
        Some(out)
    }

    /// The message into `out`'s start, and how many bytes it took; `None`
    /// when it does not fit or the wire cannot say it, and nothing is
    /// written in that case.
    pub fn encode_into(&self, out: &mut [u8]) -> Option<usize> {
        let bytes = self.to_vec()?;
        let dest = out.get_mut(..bytes.len())?;
        dest.copy_from_slice(&bytes);
        Some(bytes.len())
    }

    /// The message at the buffer's start and the bytes it took, or `None`
    /// when the buffer does not hold one whole message.
    pub fn decode(buf: &[u8]) -> Option<(Message, usize)> {
        let size = u32::from_le_bytes(buf.get(0..4)?.try_into().ok()?) as usize;
        if size < HEADER_LEN || size > buf.len() {
            return None;
        }
        let frame = &buf[..size];
        let kind = Type::from_u8(*frame.get(4)?)?;
        let tag = u16::from_le_bytes(frame.get(5..7)?.try_into().ok()?);
        let mut c = Cursor { buf: frame, at: HEADER_LEN };
        let message = match kind {
            Type::Thello => Message::Thello { tag, version: c.u32()?, uid: c.u32()? },
            Type::Rhello => Message::Rhello { tag, version: c.u32()?, uid: c.u32()? },
            Type::Tgoodbye => Message::Tgoodbye { tag },
            Type::Rerror => {
                let n = c.u16()? as usize;
                Message::Rerror { tag, ename: c.take(n)?.to_vec() }
            }
            Type::Tping => Message::Tping { tag },
            Type::Rping => Message::Rping { tag },
            Type::Tread => {
                let score = c.score()?;
                let block_type = c.u8()?;
                let count = c.u32()?;
                if count as usize > MAX_BLOCK {
                    return None;
                }
                Message::Tread { tag, score, block_type, count }
            }
            Type::Rread => {
                let block_type = c.u8()?;
                let count = c.u32()? as usize;
                if count > MAX_BLOCK {
                    return None;
                }
                Message::Rread { tag, block_type, data: c.take(count)?.to_vec() }
            }
            Type::Twrite => {
                let block_type = c.u8()?;
                let count = c.u32()? as usize;
                if count > MAX_BLOCK {
                    return None;
                }
                Message::Twrite { tag, block_type, data: c.take(count)?.to_vec() }
            }
            Type::Rwrite => Message::Rwrite { tag, score: c.score()? },
            Type::Tsync => Message::Tsync { tag },
            Type::Rsync => Message::Rsync { tag },
        };
        (c.at == size).then_some((message, size))
    }
}

/// The donor's `readn`: as much as the stream gives before it ends.
fn readn<R: Read>(from: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut done = 0;
    while done < buf.len() {
        match from.read(&mut buf[done..]) {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(done)
}

/// The next frame's bytes; `Ok(None)` at end of file or when a frame stops
/// early.  A length under [`HEADER_LEN`] or over `max` is the donor's bad
/// length, an error rather than a short frame.
pub fn read_message<R: Read>(from: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut head = [0u8; 4];
    if readn(from, &mut head)? != 4 {
        return Ok(None);
    }
    let size = u32::from_le_bytes(head) as usize;
    if size < HEADER_LEN || size > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "bad length in Venti message header",
        ));
    }
    let mut bytes = vec![0u8; size];
    bytes[..4].copy_from_slice(&head);
    if readn(from, &mut bytes[4..])? != size - 4 {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// Write one whole frame and flush the stream.
pub fn write_message<W: Write>(to: &mut W, bytes: &[u8]) -> io::Result<()> {
    to.write_all(bytes)?;
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn score(byte: u8) -> [u8; SCORE_LEN] {
        [byte; SCORE_LEN]
    }

    fn samples() -> Vec<Message> {
        vec![
            Message::Thello { tag: 0xffff, version: VERSION, uid: 1001 },
            Message::Rhello { tag: 0xffff, version: VERSION, uid: 1001 },
            Message::Tgoodbye { tag: 9 },
            Message::Rerror { tag: 3, ename: b"not found".to_vec() },
            Message::Tping { tag: 4 },
            Message::Rping { tag: 4 },
            Message::Tread { tag: 1, score: score(0xAB), block_type: 0, count: 65_536 },
            Message::Rread { tag: 1, block_type: 1, data: vec![7; 65_536] },
            Message::Twrite { tag: 2, block_type: 3, data: vec![9; 65_536] },
            Message::Rwrite { tag: 2, score: score(0xCD) },
            Message::Tsync { tag: 5 },
            Message::Rsync { tag: 5 },
        ]
    }

    #[test]
    fn every_type_round_trips_through_its_bytes() {
        for message in samples() {
            let bytes = message.to_vec().expect("encodes");
            assert_eq!(bytes.len(), message.encoded_size().unwrap());
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize, bytes.len());
            assert_eq!(bytes[4], message.kind().number());
            let (back, took) = Message::decode(&bytes).expect("decodes");
            assert_eq!(took, bytes.len());
            assert_eq!(back, message);
        }
    }

    #[test]
    fn the_size_field_counts_the_message_exactly() {
        let bytes = samples()[0].to_vec().unwrap();
        for delta in [0usize, 1, 2, 1000] {
            let mut moved = bytes.clone();
            let size = u32::try_from(bytes.len() + delta).unwrap();
            moved[..4].copy_from_slice(&size.to_le_bytes());
            assert_eq!(Message::decode(&moved).is_none(), delta != 0, "delta {delta}");
        }
        for size in 0u32..HEADER_LEN as u32 {
            let mut moved = bytes.clone();
            moved[..4].copy_from_slice(&size.to_le_bytes());
            assert!(Message::decode(&moved).is_none(), "size {size}");
        }
    }

    #[test]
    fn a_truncated_frame_is_none_at_every_length() {
        for message in samples() {
            let bytes = message.to_vec().unwrap();
            for cut in 0..bytes.len() {
                assert!(Message::decode(&bytes[..cut]).is_none(), "{message:?} cut to {cut}");
            }
        }
    }

    #[test]
    fn counts_are_bounded_before_an_allocation() {
        // Rread, type 0, count one past the largest block, no data.
        let mut bytes = vec![0u8; HEADER_LEN + 5];
        let len = bytes.len() as u32;
        bytes[..4].copy_from_slice(&len.to_le_bytes());
        bytes[4] = Type::Rread.number();
        bytes[7] = 0;
        bytes[8..12].copy_from_slice(&(MAX_BLOCK as u32 + 1).to_le_bytes());
        assert!(Message::decode(&bytes).is_none());
        // Twrite's.
        bytes[4] = Type::Twrite.number();
        assert!(Message::decode(&bytes).is_none());
        // A message that claims more data than its frame holds.
        bytes[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(Message::decode(&bytes).is_none());
    }

    #[test]
    fn a_name_over_the_wire_is_refused_not_cut() {
        let long = Message::Rerror { tag: 0, ename: vec![b'x'; MAX_ERROR + 1] };
        assert!(long.encoded_size().is_none());
        assert!(long.to_vec().is_none());
        let longest = Message::Rerror { tag: 0, ename: vec![b'x'; MAX_ERROR] };
        assert_eq!(longest.encoded_size(), Some(HEADER_LEN + 2 + MAX_ERROR));
        let (back, _) = Message::decode(&longest.to_vec().unwrap()).unwrap();
        assert_eq!(back, longest);
    }

    #[test]
    fn unknown_types_and_stray_bytes_are_none() {
        let mut bytes = samples()[0].to_vec().unwrap();
        for number in [0u8, 1, 12, 17, 20, 255] {
            bytes[4] = number;
            assert!(Message::decode(&bytes).is_none(), "type {number}");
        }
        let bytes = samples()[0].to_vec().unwrap();
        let mut padded = bytes.clone();
        padded.extend_from_slice(b"junk");
        let (back, took) = Message::decode(&padded).unwrap();
        assert_eq!((back, took), (samples()[0].clone(), bytes.len()));
    }

    /// A stream in memory: what is left to read and what was written.
    #[derive(Default)]
    struct Mem {
        input: Vec<u8>,
        at: usize,
        output: Vec<u8>,
    }

    impl Read for Mem {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.input.len().saturating_sub(self.at));
            buf[..n].copy_from_slice(&self.input[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for Mem {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_stream_of_frames_round_trips_and_a_short_one_ends_it() {
        let mut wire = Vec::new();
        for message in samples() {
            wire.extend_from_slice(&message.to_vec().unwrap());
        }
        let mut stream = Mem { input: wire.clone(), ..Mem::default() };
        for message in samples() {
            let bytes = read_message(&mut stream, MAX_FRAME).unwrap().expect("a frame");
            assert_eq!(Message::decode(&bytes).unwrap().0, message);
        }
        assert!(read_message(&mut stream, MAX_FRAME).unwrap().is_none());
        // One byte short of a frame: end of file, no panic.
        let mut stream = Mem { input: wire[..wire.len() - 1].to_vec(), ..Mem::default() };
        let mut frames = 0;
        while let Some(bytes) = read_message(&mut stream, MAX_FRAME).unwrap() {
            assert!(Message::decode(&bytes).is_some());
            frames += 1;
        }
        assert_eq!(frames, samples().len() - 1);
        // A header over the maximum is an error.
        let mut stream =
            Mem { input: (MAX_FRAME as u32 + 1).to_le_bytes().to_vec(), ..Mem::default() };
        assert!(read_message(&mut stream, MAX_FRAME).is_err());
        // A whole frame written comes back whole.
        let bytes = samples()[6].to_vec().unwrap();
        let mut stream = Mem::default();
        write_message(&mut stream, &bytes).unwrap();
        assert_eq!(stream.output, bytes);
    }

    #[test]
    fn write_message_flushes_buffered_streams() {
        struct FlushTrack {
            buf: Vec<u8>,
            flushes: usize,
        }
        impl Write for FlushTrack {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.buf.extend_from_slice(data);
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.flushes += 1;
                Ok(())
            }
        }
        let bytes = samples()[0].to_vec().unwrap();
        let mut sink = FlushTrack { buf: Vec::new(), flushes: 0 };
        write_message(&mut sink, &bytes).unwrap();
        assert_eq!(sink.buf, bytes);
        assert_eq!(sink.flushes, 1, "write_message must flush to avoid stdio/buffered deadlocks");
    }
}
