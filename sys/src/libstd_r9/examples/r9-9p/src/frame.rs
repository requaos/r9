//! Framing — `read9pmsg.c` (libc/9sys) and `respond`'s one write
//! (lib9p/srv.c): finding a message's bytes in a stream.
//!
//! A stream carries messages back to back, each saying its own length
//! in its first four bytes.  [`read_message`] reads the length and then
//! exactly what it says, in a buffer of `max` bytes the caller allows:
//! a length of four bytes or less, or one over `max`, is an error, as
//! the donor's is.  End of file before a message begins is `Ok(None)`,
//! and so is a message that stops early — the session is over either
//! way — where an error that ends one says itself.

use std::io::{self, Read, Write};

/// What `read9pmsg` says of a length the buffer cannot hold.
pub const BAD_LENGTH: &str = "bad length in 9P2000 message header";

/// The donor's `readn`: as much of `buf` as the stream gives before it
/// ends — `Ok(0)` at end of file at once.  An interrupted read is taken
/// again.
fn readn<R: Read>(from: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    let mut t = 0;
    while t < buf.len() {
        match from.read(&mut buf[t..]) {
            Ok(0) => break,
            Ok(n) => t += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(t)
}

/// `read9pmsg`: the next message's bytes — its four-byte length first —
/// in a vector of its own; `Ok(None)` at end of file.
///
/// A message is from five to `max` bytes.  A length outside that is an
/// error carrying [`BAD_LENGTH`], the donor's words; so is a read that
/// fails.  A message cut short by end of file is `Ok(None)`, as the
/// donor answers 0 for it.
pub fn read_message<R: Read>(from: &mut R, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut head = [0u8; 4];
    if readn(from, &mut head)? != 4 {
        return Ok(None);
    }
    let size = u32::from_le_bytes(head) as usize;
    if size <= 4 || size > max {
        return Err(io::Error::new(io::ErrorKind::InvalidData, BAD_LENGTH));
    }
    let mut bytes = vec![0u8; size];
    bytes[..4].copy_from_slice(&head);
    if readn(from, &mut bytes[4..])? != size - 4 {
        return Ok(None);
    }
    Ok(Some(bytes))
}

/// The donor's `respond`: a message written whole, in one `write_all`.
/// One 9P message, whole, and then out: a stdio server's writer may be
/// line-buffered (the std's `Stdout` is), and a reply carries no newline
/// to flush it.
pub fn write_message<W: Write>(to: &mut W, message: &[u8]) -> io::Result<()> {
    to.write_all(message)?;
    to.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Msg;

    /// A stream that gives one byte for a read, as a pipe or a socket may.
    struct Dribble<'a>(&'a [u8]);

    impl Read for Dribble<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.0[0];
            self.0 = &self.0[1..];
            Ok(1)
        }
    }

    /// A stream that takes one byte for a write.
    struct Trickle(Vec<u8>);

    impl Write for Trickle {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            self.0.push(buf[0]);
            Ok(1)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_stream_that_gives_a_byte_at_a_time_is_read_to_the_end() {
        let bytes =
            Msg::Tversion { tag: 0, msize: 8216, version: b"9P2000".to_vec() }.to_vec().unwrap();
        let mut read = Dribble(&bytes);
        assert_eq!(read_message(&mut read, 100).unwrap(), Some(bytes.clone()));
        // And one that stops a byte short is end of file.
        let mut read = Dribble(&bytes[..bytes.len() - 1]);
        assert!(read_message(&mut read, 100).unwrap().is_none());
    }

    #[test]
    fn a_stream_that_takes_a_byte_at_a_time_is_written_to_the_end() {
        let bytes = Msg::Rread { tag: 1, data: b"0123456789".to_vec() }.to_vec().unwrap();
        let mut sink = Trickle(Vec::new());
        write_message(&mut sink, &bytes).unwrap();
        assert_eq!(sink.0, bytes);
    }

    /// A writer that holds its bytes until it is flushed, as a line
    /// buffer does: a reply has no newline to release them.
    struct LineBuffer {
        held: Vec<u8>,
        out: Vec<u8>,
    }

    impl Write for LineBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.held.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.out.append(&mut self.held);
            Ok(())
        }
    }

    #[test]
    fn a_reply_is_flushed_out_of_a_line_buffer() {
        let bytes = Msg::Rversion { tag: 0, msize: 8216, version: b"9P2000".to_vec() }
            .to_vec()
            .unwrap();
        let mut sink = LineBuffer { held: Vec::new(), out: Vec::new() };
        write_message(&mut sink, &bytes).unwrap();
        assert!(sink.held.is_empty(), "the reply stayed in the line buffer");
        assert_eq!(sink.out, bytes);
    }

    /// A stream that fails once with the given error before its bytes.
    struct Faltering<'a> {
        bytes: &'a [u8],
        error: Option<io::ErrorKind>,
    }

    impl Read for Faltering<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some(kind) = self.error.take() {
                return Err(io::Error::new(kind, "a failure of the stream"));
            }
            let n = buf.len().min(self.bytes.len());
            buf[..n].copy_from_slice(&self.bytes[..n]);
            self.bytes = &self.bytes[n..];
            Ok(n)
        }
    }

    fn size(n: usize) -> [u8; 4] {
        (n as u32).to_le_bytes()
    }

    #[test]
    fn a_message_is_its_length_and_no_more() {
        // Rflush, tag 7: seven bytes.
        let stream = [7u8, 0, 0, 0, 109, 7, 0];
        let (message, _) = Msg::decode(&stream).unwrap();
        assert_eq!(message, Msg::Rflush { tag: 7 });
        let mut read = stream.as_slice();
        let bytes = read_message(&mut read, 100).unwrap().unwrap();
        assert_eq!(bytes, stream);
        assert!(read_message(&mut read, 100).unwrap().is_none());
    }

    #[test]
    fn three_messages_in_a_stream_come_out_in_order() {
        let mut stream = Vec::new();
        for tag in [1u16, 2, 3] {
            stream.extend_from_slice(&Msg::Rclunk { tag }.to_vec().unwrap());
        }
        let mut read = stream.as_slice();
        for tag in [1u16, 2, 3] {
            let bytes = read_message(&mut read, 100).unwrap().unwrap();
            assert_eq!(Msg::decode(&bytes), Some((Msg::Rclunk { tag }, 7)));
        }
        assert!(read_message(&mut read, 100).unwrap().is_none());
    }

    #[test]
    fn end_of_file_before_a_message_is_none() {
        for bytes in [&b""[..], &[1], &[1, 2], &[1, 2, 3]] {
            let mut read = bytes;
            assert!(read_message(&mut read, 100).unwrap().is_none(), "{bytes:?}");
        }
    }

    #[test]
    fn a_length_of_four_or_less_is_the_donor_error() {
        for n in 0u32..5 {
            let head = size(n as usize);
            let mut read = head.as_slice();
            let err = read_message(&mut read, 100).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "size {n}");
            assert_eq!(err.to_string(), BAD_LENGTH, "size {n}");
        }
    }

    #[test]
    fn a_length_over_the_buffer_is_the_donor_error() {
        // A Tclunk — the head and a four-byte fid, eleven bytes — with
        // room for one less.
        let bytes = Msg::Tclunk { tag: 0, fid: 1 }.to_vec().unwrap();
        assert_eq!(bytes.len(), 4 + 1 + 2 + 4);
        let mut read = bytes.as_slice();
        let err = read_message(&mut read, bytes.len() - 1).unwrap_err();
        assert_eq!(err.to_string(), BAD_LENGTH);
        // With room for exactly its length it is a message.
        let mut read = bytes.as_slice();
        assert_eq!(read_message(&mut read, bytes.len()).unwrap(), Some(bytes));
        // And no room at all still finds end of file.
        let mut read = [].as_slice();
        assert!(read_message(&mut read, 0).unwrap().is_none());
    }

    #[test]
    fn a_message_cut_short_is_none() {
        // Tversion of 19 bytes, cut everywhere after the length.
        let bytes =
            Msg::Tversion { tag: 0, msize: 8, version: b"9P2000".to_vec() }.to_vec().unwrap();
        for cut in 4..bytes.len() {
            let mut read = &bytes[..cut];
            assert!(read_message(&mut read, 100).unwrap().is_none(), "cut to {cut}");
        }
    }

    #[test]
    fn an_error_says_itself() {
        // A failure on the count: the donor's -1.
        let mut read =
            Faltering { bytes: &[7, 0, 0, 0, 109, 0, 0], error: Some(io::ErrorKind::BrokenPipe) };
        let err = read_message(&mut read, 100).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::BrokenPipe);
        // An interruption is taken again.
        let stream = [7u8, 0, 0, 0, 109, 5, 0];
        let mut read = Faltering { bytes: &stream, error: Some(io::ErrorKind::Interrupted) };
        let bytes = read_message(&mut read, 100).unwrap().unwrap();
        assert_eq!(Msg::decode(&bytes), Some((Msg::Rflush { tag: 5 }, 7)));
    }

    #[test]
    fn a_message_is_written_whole() {
        let bytes = Msg::Tstat { tag: 9, fid: 3 }.to_vec().unwrap();
        let mut sink = Vec::new();
        write_message(&mut sink, &bytes).unwrap();
        assert_eq!(sink, bytes);
    }
}
