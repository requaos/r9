//! `virtio-input` (device id 18): r9 `MouseEvent`/`KeyEvent` to Linux
//! evdev records.
//!
//! Queue 0 is the event queue.  Each [`InputEvent`] is the eight-byte
//! `struct input_event` without the timestamp: `type`, `code`, `value`,
//! little-endian.

use std::collections::VecDeque;

use r9_draw::{KeyEvent, MouseEvent, Point};

use crate::mem::GuestMemory;
use crate::virtio::{HostInput, VirtQueue, VirtioDevice, VirtioError};

pub const VIRTIO_ID_INPUT: u32 = 18;
pub const EVENT_QUEUE: u16 = 0;
pub const STATUS_QUEUE: u16 = 1;

pub const EV_SYN: u16 = 0x00;
pub const EV_KEY: u16 = 0x01;
pub const EV_REL: u16 = 0x02;

pub const SYN_REPORT: u16 = 0;
pub const REL_X: u16 = 0;
pub const REL_Y: u16 = 1;
pub const REL_WHEEL: u16 = 8;

pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const BTN_MIDDLE: u16 = 0x112;

pub const KEY_ESC: u16 = 1;
pub const KEY_1: u16 = 2;
pub const KEY_2: u16 = 3;
pub const KEY_3: u16 = 4;
pub const KEY_4: u16 = 5;
pub const KEY_5: u16 = 6;
pub const KEY_6: u16 = 7;
pub const KEY_7: u16 = 8;
pub const KEY_8: u16 = 9;
pub const KEY_9: u16 = 10;
pub const KEY_0: u16 = 11;
pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_TAB: u16 = 15;
pub const KEY_Q: u16 = 16;
pub const KEY_ENTER: u16 = 28;
pub const KEY_LEFTSHIFT: u16 = 42;
pub const KEY_SPACE: u16 = 57;
pub const KEY_UP: u16 = 103;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_DOWN: u16 = 108;
pub const KEY_DELETE: u16 = 111;

pub const CFG_ID_NAME: u8 = 0x01;
pub const CFG_ID_SERIAL: u8 = 0x02;
pub const CFG_ID_DEVS: u8 = 0x03;
pub const CFG_PROP_BITS: u8 = 0x10;
pub const CFG_EV_BITS: u8 = 0x11;
pub const CFG_ABS_INFO: u8 = 0x12;
pub const CFG_DATA_LEN: usize = 128;
pub const CFG_LEN: usize = 8 + CFG_DATA_LEN;

/// One Linux evdev record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputEvent {
    pub kind: u16,
    pub code: u16,
    pub value: i32,
}

impl InputEvent {
    pub const fn new(kind: u16, code: u16, value: i32) -> Self {
        Self { kind, code, value }
    }

    pub fn encode(self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0..2].copy_from_slice(&self.kind.to_le_bytes());
        out[2..4].copy_from_slice(&self.code.to_le_bytes());
        out[4..8].copy_from_slice(&self.value.to_le_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 8 {
            return None;
        }
        Some(Self {
            kind: u16::from_le_bytes([bytes[0], bytes[1]]),
            code: u16::from_le_bytes([bytes[2], bytes[3]]),
            value: i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]),
        })
    }
}

/// The virtio-input model.
pub struct Input {
    events: VecDeque<InputEvent>,
    select: u8,
    subsel: u8,
    size: u8,
    data: [u8; CFG_DATA_LEN],
    last: Point,
    buttons: i32,
}

impl Default for Input {
    fn default() -> Self {
        Self::new()
    }
}

impl Input {
    pub fn new() -> Self {
        let mut input = Self {
            events: VecDeque::new(),
            select: 0,
            subsel: 0,
            size: 0,
            data: [0u8; CFG_DATA_LEN],
            last: Point::new(0, 0),
            buttons: 0,
        };
        input.update_config();
        input
    }

    pub fn push_event(&mut self, event: InputEvent) {
        self.events.push_back(event);
    }

    pub fn pending(&self) -> usize {
        self.events.len()
    }

    fn update_config(&mut self) {
        self.data.fill(0);
        self.size = 0;
        match self.select {
            CFG_ID_NAME => {
                let name = b"r9sl input";
                self.data[..name.len()].copy_from_slice(name);
                self.size = name.len() as u8;
            }
            CFG_ID_SERIAL => {
                let serial = b"r9sl";
                self.data[..serial.len()].copy_from_slice(serial);
                self.size = serial.len() as u8;
            }
            CFG_ID_DEVS => {
                self.size = 0;
            }
            CFG_PROP_BITS => {
                self.size = 0;
            }
            CFG_EV_BITS => match u16::from(self.subsel) {
                EV_SYN => {
                    set_bit(&mut self.data, SYN_REPORT);
                    self.size = 8;
                }
                EV_KEY => {
                    for code in supported_keys() {
                        set_bit(&mut self.data, code);
                    }
                    self.size = CFG_DATA_LEN as u8;
                }
                EV_REL => {
                    set_bit(&mut self.data, REL_X);
                    set_bit(&mut self.data, REL_Y);
                    set_bit(&mut self.data, REL_WHEEL);
                    self.size = 8;
                }
                _ => self.size = 0,
            },
            CFG_ABS_INFO => {
                self.size = 0;
            }
            _ => {
                self.size = 0;
            }
        }
    }

    pub fn push_key(&mut self, key: KeyEvent) -> usize {
        let Some(code) = keycode_for_rune(key.rune) else {
            return 0;
        };
        self.events.push_back(InputEvent::new(EV_KEY, code, if key.pressed { 1 } else { 0 }));
        self.events.push_back(InputEvent::new(EV_SYN, SYN_REPORT, 0));
        2
    }

    pub fn push_mouse(&mut self, mouse: MouseEvent) -> usize {
        let mut count = 0;
        let dx = delta(mouse.xy.x, self.last.x);
        let dy = delta(mouse.xy.y, self.last.y);
        self.last = mouse.xy;
        if dx != 0 {
            self.events.push_back(InputEvent::new(EV_REL, REL_X, dx));
            count += 1;
        }
        if dy != 0 {
            self.events.push_back(InputEvent::new(EV_REL, REL_Y, dy));
            count += 1;
        }
        let changed = self.buttons ^ mouse.buttons;
        for (mask, code) in [
            (r9_draw::BUTTON_1, BTN_LEFT),
            (r9_draw::BUTTON_2, BTN_MIDDLE),
            (r9_draw::BUTTON_3, BTN_RIGHT),
        ] {
            if changed & mask != 0 {
                let value = i32::from(mouse.buttons & mask != 0);
                self.events.push_back(InputEvent::new(EV_KEY, code, value));
                count += 1;
            }
        }
        self.buttons = mouse.buttons;
        match mouse.scroll_direction() {
            1 => {
                self.events.push_back(InputEvent::new(EV_REL, REL_WHEEL, 1));
                count += 1;
            }
            -1 => {
                self.events.push_back(InputEvent::new(EV_REL, REL_WHEEL, -1));
                count += 1;
            }
            _ => {}
        }
        if count > 0 {
            self.events.push_back(InputEvent::new(EV_SYN, SYN_REPORT, 0));
        }
        count
    }

    fn queue_events(
        &mut self,
        q: &mut VirtQueue,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        while !self.events.is_empty() {
            let Some(chain) = q.pop_avail(mem)? else {
                break;
            };
            let room = chain.writable_capacity() as usize / 8;
            let take = room.min(self.events.len());
            if take == 0 {
                q.complete(mem, chain.head, 0)?;
                continue;
            }
            let mut bytes = Vec::with_capacity(take * 8);
            for _ in 0..take {
                if let Some(event) = self.events.pop_front() {
                    bytes.extend_from_slice(&event.encode());
                }
            }
            let written = chain.write_all(mem, &bytes)?;
            q.complete(mem, chain.head, written as u32)?;
        }
        Ok(())
    }
}

impl VirtioDevice for Input {
    fn device_id(&self) -> u32 {
        VIRTIO_ID_INPUT
    }

    fn device_name(&self) -> &'static str {
        "virtio-input"
    }

    fn num_queues(&self) -> u16 {
        2
    }

    fn config_len(&self) -> usize {
        CFG_LEN
    }

    fn read_config(&self, offset: usize, out: &mut [u8]) -> Result<(), VirtioError> {
        if offset + out.len() > CFG_LEN {
            return Err(VirtioError::BadAccess { gpa: offset as u64, size: out.len() as u8 });
        }
        let mut config = [0u8; CFG_LEN];
        config[0] = self.select;
        config[1] = self.subsel;
        config[2] = self.size;
        config[8..].copy_from_slice(&self.data);
        out.copy_from_slice(&config[offset..offset + out.len()]);
        Ok(())
    }

    fn write_config(&mut self, offset: usize, data: &[u8]) -> Result<(), VirtioError> {
        match (offset, data.first()) {
            (0, Some(select)) => self.select = *select,
            (1, Some(subsel)) => self.subsel = *subsel,
            _ => {
                return Err(VirtioError::BadAccess { gpa: offset as u64, size: data.len() as u8 });
            }
        }
        self.update_config();
        Ok(())
    }

    fn handle_queue(
        &mut self,
        queue: u16,
        q: &mut VirtQueue,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        match queue {
            EVENT_QUEUE => self.queue_events(q, mem),
            STATUS_QUEUE => {
                while let Some(chain) = q.pop_avail(mem)? {
                    q.complete(mem, chain.head, 0)?;
                }
                Ok(())
            }
            _ => Err(VirtioError::MalformedQueue),
        }
    }

    fn inject(&mut self, data: &[u8]) -> Result<(), VirtioError> {
        for chunk in data.chunks_exact(8) {
            if let Some(event) = InputEvent::decode(chunk) {
                self.events.push_back(event);
            }
        }
        Ok(())
    }

    fn host_input(&mut self, input: &HostInput) -> Result<(), VirtioError> {
        match input {
            HostInput::Key(key) => {
                self.push_key(*key);
            }
            HostInput::Mouse(mouse) => {
                self.push_mouse(*mouse);
            }
        }
        Ok(())
    }

    fn rx_queue(&self) -> Option<u16> {
        Some(EVENT_QUEUE)
    }
}

fn delta(now: i32, last: i32) -> i32 {
    let delta = i64::from(now) - i64::from(last);
    delta.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

fn set_bit(bitmap: &mut [u8], bit: u16) {
    let index = usize::from(bit) / 8;
    let shift = u32::from(bit) % 8;
    if let Some(byte) = bitmap.get_mut(index) {
        *byte |= 1u8 << shift;
    }
}

/// Plan 9 rune to Linux keycode for the keys r9SL forwards.
pub fn keycode_for_rune(rune: char) -> Option<u16> {
    Some(match rune {
        'a'..='z' => KEY_A + (rune as u16 - 'a' as u16),
        'A'..='Z' => KEY_A + (rune as u16 - 'A' as u16),
        '1' => KEY_1,
        '2' => KEY_1 + 1,
        '3' => KEY_1 + 2,
        '4' => KEY_1 + 3,
        '5' => KEY_1 + 4,
        '6' => KEY_1 + 5,
        '7' => KEY_1 + 6,
        '8' => KEY_1 + 7,
        '9' => KEY_1 + 8,
        '0' => KEY_0,
        ' ' => KEY_SPACE,
        '\n' | '\r' => KEY_ENTER,
        '\t' => KEY_TAB,
        '\x1b' => KEY_ESC,
        '\x7f' | '\x08' => KEY_BACKSPACE,
        '\u{F700}' => KEY_UP,
        '\u{F701}' => KEY_DOWN,
        '\u{F702}' => KEY_LEFT,
        '\u{F703}' => KEY_RIGHT,
        '\u{F704}' => KEY_DELETE,
        '-' => 12,
        '=' => 13,
        '[' => 26,
        ']' => 27,
        '\\' => 43,
        ';' => 39,
        '\'' => 40,
        '`' => 41,
        ',' => 51,
        '.' => 52,
        '/' => 53,
        _ => return None,
    })
}

pub const KEY_A: u16 = 30;

fn supported_keys() -> impl Iterator<Item = u16> {
    [
        KEY_ESC,
        KEY_1,
        KEY_2,
        KEY_3,
        KEY_4,
        KEY_5,
        KEY_6,
        KEY_7,
        KEY_8,
        KEY_9,
        KEY_0,
        KEY_BACKSPACE,
        KEY_TAB,
        KEY_ENTER,
        KEY_SPACE,
        KEY_LEFTSHIFT,
        KEY_UP,
        KEY_DOWN,
        KEY_LEFT,
        KEY_RIGHT,
        KEY_DELETE,
        BTN_LEFT,
        BTN_RIGHT,
        BTN_MIDDLE,
    ]
    .into_iter()
    .chain((0..26).map(|i| KEY_A + i))
}
