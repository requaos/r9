//! Bounded per-window `/dev/mouse` record queue shared by the native windev
//! server and the `/dev/wsys` model.
//!
//! Records are standard 49-byte Plan 9 `m`/`r` records. A read returns at
//! most the rest of one record, and each reader keeps its own partially
//! consumed record, so short reads never duplicate or lose bytes.

use std::collections::{BTreeMap, VecDeque};

use r9_draw::geom::Point;
use r9_draw::input::{MOUSE_PACKET_LEN, MouseEvent, SCROLL_DOWN, SCROLL_UP};

/// Maximum whole records queued per window.
pub const MOUSE_QUEUE_CAPACITY: usize = 128;
/// Slots only releases and wheel restores may use.
pub const RELEASE_RESERVE: usize = 4;
/// Physical held-button bits.
pub const HELD_MASK: i32 = 7;
/// Wheel pulse bits.
pub const WHEEL_MASK: i32 = SCROLL_UP | SCROLL_DOWN;

/// Identifies one open of `/dev/mouse` (a 9P fid in windev).
pub type ReaderId = u64;

/// What [`MouseQueue::push`] did with an event.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    /// Appended as a new record.
    Queued,
    /// Replaced the queued tail motion record.
    Coalesced,
    /// Dropped while waiting for the producer to report neutral.
    Suppressed,
    /// Saturated: the queue was replaced by a neutral reset plus latest resize.
    Reset,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Motion,
    Press,
    Release,
    Wheel,
    WheelRestore,
    Resize,
    Reset,
}

#[derive(Clone, Debug)]
struct Record {
    kind: Kind,
    bytes: [u8; MOUSE_PACKET_LEN],
}

/// Bounded mouse FIFO with per-reader short-read offsets.
#[derive(Clone, Debug, Default)]
pub struct MouseQueue {
    records: VecDeque<Record>,
    partials: BTreeMap<ReaderId, ([u8; MOUSE_PACKET_LEN], usize)>,
    // Held buttons a reader will believe after consuming every queued record.
    tail_held: i32,
    producer_held: i32,
    producer_wheel: bool,
    pointer: Point,
    latest_resize: Option<MouseEvent>,
    suppress: bool,
}

impl MouseQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whole records queued (partials excluded).
    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// True while button records are dropped until the producer reports neutral.
    pub fn is_suppressed(&self) -> bool {
        self.suppress
    }

    /// Track producer state without queueing, e.g. while nobody has the file open.
    pub fn observe(&mut self, ev: &MouseEvent) {
        if ev.resized {
            return;
        }
        self.pointer = ev.xy;
        self.producer_held = ev.buttons & HELD_MASK;
        self.producer_wheel = ev.buttons & WHEEL_MASK != 0;
    }

    /// Queue one event under the coalescing, reserve and saturation policy.
    pub fn push(&mut self, ev: &MouseEvent) -> PushOutcome {
        if ev.resized {
            self.latest_resize = Some(*ev);
            return self.admit(Kind::Resize, ev, self.normal_limit());
        }
        let after_wheel = self.producer_wheel;
        self.observe(ev);
        if self.suppress {
            if ev.buttons != 0 {
                return PushOutcome::Suppressed;
            }
            self.suppress = false;
        }
        let held = ev.buttons & HELD_MASK;
        let kind = if ev.buttons & WHEEL_MASK != 0 {
            Kind::Wheel
        } else if held & !self.tail_held != 0 {
            Kind::Press
        } else if held != self.tail_held {
            Kind::Release
        } else if after_wheel {
            Kind::WheelRestore
        } else {
            Kind::Motion
        };
        match kind {
            Kind::Motion => {
                if let Some(tail) = self.records.back_mut()
                    && tail.kind == Kind::Motion
                {
                    tail.bytes = ev.encode_49b();
                    return PushOutcome::Coalesced;
                }
                self.admit(kind, ev, self.normal_limit())
            }
            // A wheel pulse needs room for its restore below the reserve.
            Kind::Wheel => self.admit(kind, ev, self.normal_limit().saturating_sub(1)),
            Kind::Release | Kind::WheelRestore => self.admit(kind, ev, MOUSE_QUEUE_CAPACITY),
            _ => self.admit(kind, ev, self.normal_limit()),
        }
    }

    /// Take at most the rest of one record for `reader`; empty when nothing is pending.
    pub fn read(&mut self, reader: ReaderId, count: usize) -> Vec<u8> {
        if count == 0 {
            return Vec::new();
        }
        let (bytes, at) = match self.partials.remove(&reader) {
            Some(partial) => partial,
            None => match self.records.pop_front() {
                Some(rec) => (rec.bytes, 0),
                None => return Vec::new(),
            },
        };
        let end = (at + count).min(MOUSE_PACKET_LEN);
        if end < MOUSE_PACKET_LEN {
            self.partials.insert(reader, (bytes, end));
        }
        bytes[at..end].to_vec()
    }

    /// True when a read by `reader` would return data now.
    pub fn has_data_for(&self, reader: ReaderId) -> bool {
        self.partials.contains_key(&reader) || !self.records.is_empty()
    }

    /// Forget `reader`'s partially consumed record (clunk).
    pub fn close_reader(&mut self, reader: ReaderId) {
        self.partials.remove(&reader);
    }

    /// Drop all per-open state (last clunk / disconnect); a held producer stays suppressed.
    pub fn clear(&mut self) {
        self.records.clear();
        self.partials.clear();
        self.tail_held = 0;
        self.latest_resize = None;
        self.suppress = self.producer_held != 0 || self.producer_wheel;
    }

    fn normal_limit(&self) -> usize {
        MOUSE_QUEUE_CAPACITY - RELEASE_RESERVE
    }

    fn admit(&mut self, kind: Kind, ev: &MouseEvent, limit: usize) -> PushOutcome {
        if self.records.len() >= limit {
            self.saturate(ev.msec);
            return PushOutcome::Reset;
        }
        if kind != Kind::Resize {
            self.tail_held = ev.buttons & HELD_MASK;
        }
        self.records.push_back(Record { kind, bytes: ev.encode_49b() });
        PushOutcome::Queued
    }

    fn saturate(&mut self, msec: u32) {
        self.records.clear();
        let reset = MouseEvent { xy: self.pointer, buttons: 0, msec, resized: false };
        self.records.push_back(Record { kind: Kind::Reset, bytes: reset.encode_49b() });
        if let Some(resize) = self.latest_resize {
            self.records.push_back(Record { kind: Kind::Resize, bytes: resize.encode_49b() });
        }
        self.tail_held = 0;
        self.suppress = self.producer_held != 0 || self.producer_wheel;
    }
}
