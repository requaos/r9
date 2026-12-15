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

// Proposed `#i/mousex` v1 ABI (pending owner review): all record layout knowledge lives here.

/// One 54-byte `/dev/draw/mousex` record: 49-byte `m`/`r`, modifier byte, LE `u32` sequence.
pub const MOUSEX_RECORD_LEN: usize = 54;
/// Where `#i/mousex` is bound.
pub const MOUSEX_PATH: &str = "/dev/draw/mousex";
/// Control held at the sample.
pub const MOD_CTRL: u8 = 1 << 0;
/// Alt held at the sample.
pub const MOD_ALT: u8 = 1 << 1;
/// Shift held at the sample.
pub const MOD_SHIFT: u8 = 1 << 2;
/// Meta held at the sample.
pub const MOD_META: u8 = 1 << 3;
/// All modifier bits.
pub const MOD_MASK: u8 = 0x0f;
/// Flag-byte bit marking a device reset record.
pub const MOUSEX_RESET: u8 = 1 << 4;
/// Flag-byte bits that must be zero in v1.
pub const MOUSEX_RESERVED: u8 = 0xe0;

/// A decoded `/dev/draw/mousex` record.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ExtMouseEvent {
    pub event: MouseEvent,
    /// `MOD_*` bits only; the reset flag is carried separately.
    pub modifiers: u8,
    pub reset: bool,
    pub seq: u32,
}

/// Milliseconds from `earlier` to `later` across `msec` wraparound.
#[inline]
pub const fn msec_elapsed(earlier: u32, later: u32) -> u32 {
    later.wrapping_sub(earlier)
}

fn invalid_data(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Decode and strictly validate one 54-byte mousex record.
pub fn parse_mousex_record(record: &[u8]) -> io::Result<ExtMouseEvent> {
    if record.len() != MOUSEX_RECORD_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("mousex record is {} bytes, expected 54", record.len()),
        ));
    }
    let event = parse_mouse_packet(&record[..MOUSE_PACKET_LEN])?;
    let flags = record[MOUSE_PACKET_LEN];
    if flags & MOUSEX_RESERVED != 0 {
        return Err(invalid_data("mousex reserved flag bits set"));
    }
    let reset = flags & MOUSEX_RESET != 0;
    if reset && (event.resized || event.buttons != 0) {
        return Err(invalid_data("mousex reset must be 'm' with zero buttons"));
    }
    let mut seq = [0u8; 4];
    seq.copy_from_slice(&record[MOUSE_PACKET_LEN + 1..]);
    Ok(ExtMouseEvent { event, modifiers: flags & MOD_MASK, reset, seq: u32::from_le_bytes(seq) })
}

/// Encode one 54-byte mousex record, refusing reserved bits and malformed resets.
pub fn encode_mousex_record(record: &ExtMouseEvent) -> io::Result<[u8; MOUSEX_RECORD_LEN]> {
    if record.modifiers & !MOD_MASK != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mousex modifiers outside MOD_MASK",
        ));
    }
    if record.reset && (record.event.resized || record.event.buttons != 0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mousex reset must be 'm' with zero buttons",
        ));
    }
    let mut out = [0u8; MOUSEX_RECORD_LEN];
    out[..MOUSE_PACKET_LEN].copy_from_slice(&encode_mouse_packet(&record.event)?);
    out[MOUSE_PACKET_LEN] = record.modifiers | if record.reset { MOUSEX_RESET } else { 0 };
    out[MOUSE_PACKET_LEN + 1..].copy_from_slice(&record.seq.to_le_bytes());
    Ok(out)
}

/// A `/dev/draw/mousex` record reader that keeps a partial record across short reads and errors.
pub struct ExtMousectl {
    input: Box<dyn InputTransport>,
    buf: [u8; MOUSEX_RECORD_LEN],
    filled: usize,
}

impl ExtMousectl {
    /// Open `/dev/draw/mousex`.
    pub fn open() -> io::Result<Self> {
        Ok(Self::with_transport(File::open(MOUSEX_PATH)?))
    }

    /// Read from an in-memory or custom byte source.
    pub fn with_transport<T: InputTransport + 'static>(input: T) -> Self {
        Self { input: Box::new(input), buf: [0; MOUSEX_RECORD_LEN], filled: 0 }
    }

    /// Read one validated record; `Interrupted` is retried, other errors keep the partial record.
    pub fn read(&mut self) -> io::Result<ExtMouseEvent> {
        while self.filled < MOUSEX_RECORD_LEN {
            match self.input.read(&mut self.buf[self.filled..]) {
                Ok(0) => {
                    self.filled = 0;
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "short mousex read"));
                }
                Ok(n) => self.filled += n.min(MOUSEX_RECORD_LEN - self.filled),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        self.filled = 0;
        parse_mousex_record(&self.buf)
    }
}

/// Why a [`PointerSample`] is a reset/cancel.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ResetCause {
    /// The device sent a reset record.
    Device,
    /// Synthetic: mousex sequence numbers were not contiguous.
    SequenceGap,
    /// Synthetic: mousex hit EOF, an error or a malformed record; legacy fallback follows.
    SourceLost,
}

/// One pointer sample from whichever source [`PointerSource`] holds.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PointerSample {
    pub event: MouseEvent,
    /// `MOD_*` bits, or `None` when unknown (legacy source or synthetic reset).
    pub modifiers: Option<u8>,
    /// Set for resets; such samples always have zero buttons.
    pub reset: Option<ResetCause>,
    /// The mousex sequence number of a real mousex record.
    pub seq: Option<u32>,
}

enum SourceState {
    Extended(ExtMousectl),
    Lost,
    Legacy(Mousectl),
    Failed,
}

type FallbackOpen = Box<dyn FnOnce() -> io::Result<Mousectl>>;

/// A single pointer source: mousex when available, otherwise legacy `/dev/mouse`.
pub struct PointerSource {
    state: SourceState,
    fallback: Option<FallbackOpen>,
    last_seq: Option<u32>,
    queued: Option<ExtMouseEvent>,
    current: MouseEvent,
}

impl PointerSource {
    /// Open `/dev/draw/mousex`, or `/dev/mouse` if that is absent or refused.
    pub fn open() -> io::Result<Self> {
        Self::from_open(File::open(MOUSEX_PATH), Mousectl::open)
    }

    /// Use the result of opening mousex; `fallback` runs only if it failed now or is lost later.
    pub fn from_open<T, F>(mousex: io::Result<T>, fallback: F) -> io::Result<Self>
    where
        T: InputTransport + 'static,
        F: FnOnce() -> io::Result<Mousectl> + 'static,
    {
        let (state, fallback): (SourceState, Option<FallbackOpen>) = match mousex {
            Ok(input) => (
                SourceState::Extended(ExtMousectl::with_transport(input)),
                Some(Box::new(fallback)),
            ),
            Err(_) => (SourceState::Legacy(fallback()?), None),
        };
        Ok(Self { state, fallback, last_seq: None, queued: None, current: MouseEvent::default() })
    }

    /// True while samples carry a modifier snapshot.
    pub fn modifiers_available(&self) -> bool {
        matches!(self.state, SourceState::Extended(_))
    }

    /// The most recently delivered event.
    pub fn current(&self) -> MouseEvent {
        self.current
    }

    /// Read the next sample, synthesizing a zero-button reset on a sequence gap or source loss.
    pub fn read(&mut self) -> io::Result<PointerSample> {
        loop {
            match &mut self.state {
                SourceState::Extended(ctl) => {
                    if let Some(record) = self.queued.take() {
                        return Ok(self.deliver(record));
                    }
                    let record = match ctl.read() {
                        Ok(record) => record,
                        Err(_) => {
                            self.state = SourceState::Lost;
                            self.queued = None;
                            return Ok(self.cancel(ResetCause::SourceLost, self.current.msec));
                        }
                    };
                    if self.last_seq.is_some_and(|last| record.seq != last.wrapping_add(1)) {
                        self.queued = Some(record);
                        return Ok(self.cancel(ResetCause::SequenceGap, record.event.msec));
                    }
                    return Ok(self.deliver(record));
                }
                SourceState::Lost => {
                    let open = self.fallback.take();
                    match open.map_or_else(|| Err(source_failed()), |open| open()) {
                        Ok(mouse) => self.state = SourceState::Legacy(mouse),
                        Err(e) => {
                            self.state = SourceState::Failed;
                            return Err(e);
                        }
                    }
                }
                SourceState::Legacy(mouse) => {
                    let event = mouse.read()?;
                    self.current = event;
                    return Ok(PointerSample { event, modifiers: None, reset: None, seq: None });
                }
                SourceState::Failed => return Err(source_failed()),
            }
        }
    }

    fn deliver(&mut self, record: ExtMouseEvent) -> PointerSample {
        self.last_seq = Some(record.seq);
        self.current = record.event;
        PointerSample {
            event: record.event,
            modifiers: Some(record.modifiers),
            reset: record.reset.then_some(ResetCause::Device),
            seq: Some(record.seq),
        }
    }

    fn cancel(&mut self, cause: ResetCause, msec: u32) -> PointerSample {
        let event = MouseEvent { xy: self.current.xy, buttons: 0, msec, resized: false };
        self.current = event;
        PointerSample { event, modifiers: None, reset: Some(cause), seq: None }
    }
}

fn source_failed() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "pointer source and fallback unavailable")
}

/// One step of a [`ScriptedTransport`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ScriptStep {
    /// Bytes delivered across as many reads as the caller's buffer needs.
    Bytes(Vec<u8>),
    /// One read fails with this kind.
    Error(io::ErrorKind),
    /// One read returns 0.
    Eof,
}

/// A deterministic transport for chunked reads, EOF and error injection; returns 0 once exhausted.
#[derive(Clone, Debug, Default)]
pub struct ScriptedTransport {
    steps: std::collections::VecDeque<ScriptStep>,
}

impl ScriptedTransport {
    pub fn new(steps: impl IntoIterator<Item = ScriptStep>) -> Self {
        Self { steps: steps.into_iter().collect() }
    }
}

impl InputTransport for ScriptedTransport {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while let Some(step) = self.steps.pop_front() {
            match step {
                ScriptStep::Bytes(bytes) if bytes.is_empty() => {}
                ScriptStep::Bytes(mut bytes) => {
                    let n = bytes.len().min(buf.len());
                    buf[..n].copy_from_slice(&bytes[..n]);
                    if n < bytes.len() {
                        self.steps.push_front(ScriptStep::Bytes(bytes.split_off(n)));
                    }
                    return Ok(n);
                }
                ScriptStep::Error(kind) => return Err(kind.into()),
                ScriptStep::Eof => return Ok(0),
            }
        }
        Ok(0)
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
