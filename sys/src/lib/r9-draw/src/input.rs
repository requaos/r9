//! `/dev/mouse` and `/dev/cons` input, with deterministic transports for
//! host tests.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};

use crate::geom::Point;

/// One 49-byte Plan 9 mouse record.
pub const MOUSE_PACKET_LEN: usize = 49;

/// Button 1 (left).
pub const BUTTON_1: i32 = 1;
/// Button 2 (middle).
pub const BUTTON_2: i32 = 2;
/// Button 3 (right).
pub const BUTTON_3: i32 = 4;
/// Scroll up.
pub const SCROLL_UP: i32 = 8;
/// Scroll down.
pub const SCROLL_DOWN: i32 = 16;

/// A decoded `/dev/mouse` event.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct MouseEvent {
    pub xy: Point,
    pub buttons: i32,
    pub msec: u32,
    /// True for a `'r'` resize record.
    pub resized: bool,
}

/// One raw `/dev/cons` key event.  Plan 9 runes are the key identity:
/// printable UTF-8, control characters, or a Private Use Area sequence.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct KeyEvent {
    pub rune: char,
    pub pressed: bool,
}

impl KeyEvent {
    #[inline]
    pub const fn down(rune: char) -> Self {
        Self { rune, pressed: true }
    }

    #[inline]
    pub const fn up(rune: char) -> Self {
        Self { rune, pressed: false }
    }

    /// `Keyboardctl` has no key-up record; a rune arrives as a down event.
    #[inline]
    pub const fn from_rune(rune: char) -> Self {
        Self::down(rune)
    }
}

impl MouseEvent {
    #[inline]
    pub const fn has_button(&self, button: i32) -> bool {
        self.buttons & button != 0
    }

    /// `+1` for a scroll-up pulse, `-1` for scroll down, `0` otherwise.
    #[inline]
    pub const fn scroll_direction(&self) -> i32 {
        if self.buttons & SCROLL_UP != 0 {
            1
        } else if self.buttons & SCROLL_DOWN != 0 {
            -1
        } else {
            0
        }
    }

    /// Encode a 49-byte `/dev/mouse` record. Each 12-byte field leaves
    /// 11 characters before its trailing space, exactly enough for `i32::MIN`.
    pub fn encode_49b(&self) -> [u8; MOUSE_PACKET_LEN] {
        encode_mouse_packet(self).expect("i32/u32 fields always fit 11 characters")
    }
}

/// A byte source for [`Mousectl`] and [`Keyboardctl`].
pub trait InputTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
}

impl InputTransport for File {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Read::read(self, buf)
    }
}

impl InputTransport for io::Cursor<Vec<u8>> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Read::read(self, buf)
    }
}

/// Decode one 49-byte `'m'` / `'r'` record.
pub fn parse_mouse_packet(packet: &[u8]) -> io::Result<MouseEvent> {
    if packet.len() != MOUSE_PACKET_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("mouse packet is {} bytes, expected 49", packet.len()),
        ));
    }
    let resized = match packet[0] {
        b'm' => false,
        b'r' => true,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("mouse packet opcode {other:#x}, expected 'm' or 'r'"),
            ));
        }
    };
    Ok(MouseEvent {
        xy: Point::new(parse_i32(&packet[1..13])?, parse_i32(&packet[13..25])?),
        buttons: parse_i32(&packet[25..37])?,
        msec: parse_u32(&packet[37..49])?,
        resized,
    })
}

/// Encode one 49-byte `'m'` / `'r'` record with 12-byte fixed-width fields.
pub fn encode_mouse_packet(event: &MouseEvent) -> io::Result<[u8; MOUSE_PACKET_LEN]> {
    let mut out = [b' '; MOUSE_PACKET_LEN];
    out[0] = if event.resized { b'r' } else { b'm' };
    write_field(&mut out[1..13], &event.xy.x.to_string())?;
    write_field(&mut out[13..25], &event.xy.y.to_string())?;
    write_field(&mut out[25..37], &event.buttons.to_string())?;
    write_field(&mut out[37..49], &event.msec.to_string())?;
    Ok(out)
}

fn write_field(field: &mut [u8], value: &str) -> io::Result<()> {
    if value.len() > field.len() - 1 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "mouse field overflows 12 bytes"));
    }
    field.fill(b' ');
    let start = field.len() - 1 - value.len();
    field[start..start + value.len()].copy_from_slice(value.as_bytes());
    Ok(())
}

fn parse_i32(field: &[u8]) -> io::Result<i32> {
    field_text(field)?.parse::<i32>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad mouse integer {:?}", field_text(field)),
        )
    })
}

fn parse_u32(field: &[u8]) -> io::Result<u32> {
    field_text(field)?.parse::<u32>().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("bad mouse integer {:?}", field_text(field)),
        )
    })
}

fn field_text(field: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(field)
        .map(str::trim)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "mouse field is not ASCII"))
}

/// A `/dev/mouse` reader.
pub struct Mousectl {
    input: Box<dyn InputTransport>,
    pub current: MouseEvent,
}

impl Mousectl {
    /// Open `/dev/mouse`.
    pub fn open() -> io::Result<Self> {
        Ok(Self::with_transport(File::open("/dev/mouse")?))
    }

    /// Read from an in-memory or custom byte source.
    pub fn with_transport<T: InputTransport + 'static>(input: T) -> Self {
        Self { input: Box::new(input), current: MouseEvent::default() }
    }

    /// Read one complete record.
    pub fn read(&mut self) -> io::Result<MouseEvent> {
        let mut packet = [0u8; MOUSE_PACKET_LEN];
        read_exact(&mut *self.input, &mut packet)?;
        let event = parse_mouse_packet(&packet)?;
        self.current = event;
        Ok(event)
    }
}

/// A `/dev/cons` UTF-8 rune reader.
pub struct Keyboardctl {
    input: Box<dyn InputTransport>,
    consctl: Option<File>,
}

impl Keyboardctl {
    /// Open `/dev/cons` and, when available, put `/dev/consctl` in raw mode.
    pub fn open() -> io::Result<Self> {
        let input = File::open("/dev/cons")?;
        let consctl = OpenOptions::new().write(true).open("/dev/consctl").ok().map(|mut file| {
            let _ = file.write_all(b"rawon");
            file
        });
        Ok(Self { input: Box::new(input), consctl })
    }

    /// Read from an in-memory or custom byte source.
    pub fn with_transport<T: InputTransport + 'static>(input: T) -> Self {
        Self { input: Box::new(input), consctl: None }
    }

    /// Read one complete UTF-8 rune.
    pub fn read_rune(&mut self) -> io::Result<char> {
        let mut bytes = [0u8; 4];
        read_exact(&mut *self.input, &mut bytes[..1])?;
        let width = utf8_width(bytes[0]);
        if width > 1 {
            read_exact(&mut *self.input, &mut bytes[1..width])?;
        }
        let text = std::str::from_utf8(&bytes[..width]).map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 from /dev/cons")
        })?;
        text.chars()
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty UTF-8 rune"))
    }

    /// Read one rune as a key-down event.
    pub fn read_key(&mut self) -> io::Result<KeyEvent> {
        self.read_rune().map(KeyEvent::from_rune)
    }
}

impl Drop for Keyboardctl {
    fn drop(&mut self) {
        if let Some(consctl) = &mut self.consctl {
            let _ = consctl.write_all(b"rawoff");
        }
    }
}

fn read_exact(input: &mut dyn InputTransport, buf: &mut [u8]) -> io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = input.read(&mut buf[filled..])?;
        if n == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short read"));
        }
        filled += n;
    }
    Ok(())
}

fn utf8_width(byte: u8) -> usize {
    match byte {
        0x00..=0x7F => 1,
        0xC0..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF7 => 4,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mouse_packets_round_trip_with_chords_and_scroll() {
        for buttons in [0, 1, 2, 3, 4, 5, 8, 16] {
            let event =
                MouseEvent { xy: Point::new(-12, 345), buttons, msec: 1150, resized: buttons == 0 };
            let packet = encode_mouse_packet(&event).unwrap();
            assert_eq!(packet.len(), 49);
            assert_eq!(packet[0], if event.resized { b'r' } else { b'm' });
            assert_eq!(std::str::from_utf8(&packet[1..13]).unwrap().trim(), "-12");
            assert_eq!(std::str::from_utf8(&packet[13..25]).unwrap().trim(), "345");
            assert_eq!(std::str::from_utf8(&packet[25..37]).unwrap().trim(), buttons.to_string());
            assert_eq!(parse_mouse_packet(&packet).unwrap(), event);
        }
        let scroll = MouseEvent { buttons: SCROLL_UP, ..MouseEvent::default() };
        assert_eq!(scroll.scroll_direction(), 1);
        assert!(MouseEvent { buttons: BUTTON_1 | BUTTON_2, ..scroll }.has_button(BUTTON_2));
    }

    #[test]
    fn malformed_mouse_packets_are_refused() {
        assert!(parse_mouse_packet(b"m").is_err());
        let mut packet = encode_mouse_packet(&MouseEvent::default()).unwrap();
        packet[0] = b'x';
        assert!(parse_mouse_packet(&packet).is_err());
        packet[0] = b'm';
        packet[1..13].copy_from_slice(b"not-a-number");
        assert!(parse_mouse_packet(&packet).is_err());
    }

    #[test]
    fn mousectl_reads_a_split_packet() {
        let event = MouseEvent { xy: Point::new(140, 80), buttons: 3, msec: 1150, resized: false };
        let mut bytes = encode_mouse_packet(&event).unwrap().to_vec();
        bytes.extend_from_slice(
            &encode_mouse_packet(&MouseEvent { resized: true, ..event }).unwrap(),
        );
        let mut ctl = Mousectl::with_transport(io::Cursor::new(bytes));
        assert_eq!(ctl.read().unwrap(), event);
        assert!(ctl.read().unwrap().resized);
    }

    #[test]
    fn keyboard_decodes_ascii_and_multibyte_runes() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice("q→\u{1F600}".as_bytes());
        let mut ctl = Keyboardctl::with_transport(io::Cursor::new(bytes));
        assert_eq!(ctl.read_rune().unwrap(), 'q');
        assert_eq!(ctl.read_rune().unwrap(), '→');
        assert_eq!(ctl.read_rune().unwrap(), '\u{1F600}');
        assert!(ctl.read_rune().is_err());
    }

    #[test]
    fn keyboard_exposes_raw_key_events() {
        let mut ctl = Keyboardctl::with_transport(io::Cursor::new("é".as_bytes().to_vec()));
        assert_eq!(ctl.read_key().unwrap(), KeyEvent::down('é'));
        assert_eq!(KeyEvent::from_rune('x'), KeyEvent { rune: 'x', pressed: true });
        assert!(!KeyEvent::up('x').pressed);
    }

    #[test]
    fn invalid_utf8_is_refused() {
        let mut ctl = Keyboardctl::with_transport(io::Cursor::new(vec![0xFF]));
        assert!(ctl.read_rune().is_err());
    }
}
