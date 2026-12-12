//! Edge-preserving `/dev/mouse` and `/dev/cons` queues.

#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use r9term_draw::chord::{InlinePacketBatch, PLAN9_MOUSE_PACKET_LEN, Plan9MouseRecord};

const MAX_QUEUED_MOUSE_RECORDS: usize = 256;
const MAX_QUEUED_CONS_BYTES: usize = 8192;

struct State {
    mouse: VecDeque<Plan9MouseRecord>,
    cons: VecDeque<u8>,
    raw_mode: bool,
}

/// A wakeable, bounded input queue shared with the 9P read side.
pub struct InputHub {
    state: Mutex<State>,
    wake: Condvar,
}

impl Default for InputHub {
    fn default() -> Self {
        Self::new()
    }
}

impl InputHub {
    /// An empty hub.
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State {
                mouse: VecDeque::new(),
                cons: VecDeque::new(),
                raw_mode: false,
            }),
            wake: Condvar::new(),
        }
    }

    /// Queue a synthesized batch, coalescing only pure motion.
    pub fn push_mouse_batch(&self, batch: &InlinePacketBatch) {
        let mut state = self.state.lock().expect("input hub lock");
        for rec in batch.as_slice() {
            push_mouse(&mut state.mouse, *rec);
        }
        drop(state);
        self.wake.notify_all();
    }

    /// Queue a resize record.
    pub fn notify_resize(&self, width: i32, height: i32, msec: u32) {
        let mut state = self.state.lock().expect("input hub lock");
        push_mouse(&mut state.mouse, Plan9MouseRecord::resize(width, height, msec));
        drop(state);
        self.wake.notify_all();
    }

    /// Pop one record, waiting up to `timeout` for one.
    pub fn wait_mouse(&self, timeout: Duration) -> Option<Plan9MouseRecord> {
        let mut state = self.state.lock().expect("input hub lock");
        if state.mouse.is_empty() {
            let (next, _) = self.wake.wait_timeout(state, timeout).expect("input hub wait");
            state = next;
        }
        state.mouse.pop_front()
    }

    /// Pop one record without blocking.
    pub fn pop_mouse(&self) -> Option<Plan9MouseRecord> {
        self.state.lock().expect("input hub lock").mouse.pop_front()
    }

    /// Encode and pop one 49-byte record into `out`.
    pub fn read_mouse_49b(&self, out: &mut [u8]) -> usize {
        if out.len() < PLAN9_MOUSE_PACKET_LEN {
            return 0;
        }
        let Some(rec) = self.pop_mouse() else {
            return 0;
        };
        out[..PLAN9_MOUSE_PACKET_LEN].copy_from_slice(&rec.encode_49b());
        PLAN9_MOUSE_PACKET_LEN
    }

    /// Append one UTF-8 rune to `/dev/cons`.
    pub fn push_cons_rune(&self, rune: char) {
        let mut buf = [0u8; 4];
        let text = rune.encode_utf8(&mut buf);
        let mut state = self.state.lock().expect("input hub lock");
        for b in text.bytes() {
            if state.cons.len() == MAX_QUEUED_CONS_BYTES {
                state.cons.pop_front();
            }
            state.cons.push_back(b);
        }
        drop(state);
        self.wake.notify_all();
    }

    /// Append bytes to `/dev/cons`.
    pub fn push_cons_bytes(&self, bytes: &[u8]) {
        let mut state = self.state.lock().expect("input hub lock");
        for &b in bytes {
            if state.cons.len() == MAX_QUEUED_CONS_BYTES {
                state.cons.pop_front();
            }
            state.cons.push_back(b);
        }
        drop(state);
        self.wake.notify_all();
    }

    /// Read up to `out.len()` console bytes without blocking.
    pub fn read_cons(&self, out: &mut [u8]) -> usize {
        let mut state = self.state.lock().expect("input hub lock");
        let n = out.len().min(state.cons.len());
        for slot in out.iter_mut().take(n) {
            *slot = state.cons.pop_front().expect("counted");
        }
        n
    }

    /// Set the raw-mode flag (`/dev/consctl`).
    pub fn write_consctl(&self, cmd: &str) -> Result<(), &'static str> {
        match cmd {
            "rawon" => {
                self.state.lock().expect("input hub lock").raw_mode = true;
                Ok(())
            }
            "rawoff" => {
                self.state.lock().expect("input hub lock").raw_mode = false;
                Ok(())
            }
            _ => Err("unknown consctl command"),
        }
    }

    /// Whether raw mode is on.
    pub fn raw_mode(&self) -> bool {
        self.state.lock().expect("input hub lock").raw_mode
    }

    /// The queued mouse record count.
    pub fn mouse_len(&self) -> usize {
        self.state.lock().expect("input hub lock").mouse.len()
    }

    /// The queued console byte count.
    pub fn cons_len(&self) -> usize {
        self.state.lock().expect("input hub lock").cons.len()
    }
}

fn push_mouse(queue: &mut VecDeque<Plan9MouseRecord>, rec: Plan9MouseRecord) {
    if !rec.is_resize
        && let Some(last) = queue.back_mut()
        && !last.is_resize
        && last.buttons == rec.buttons
    {
        *last = rec;
        return;
    }
    if queue.len() == MAX_QUEUED_MOUSE_RECORDS
        && let Some(index) = queue.iter().position(|r| !r.is_resize && r.buttons == 0)
    {
        queue.remove(index);
    }
    if queue.len() == MAX_QUEUED_MOUSE_RECORDS {
        queue.pop_front();
    }
    queue.push_back(rec);
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9term_draw::Point;

    fn motion(x: i32, y: i32, buttons: i32, msec: u32) -> Plan9MouseRecord {
        Plan9MouseRecord::motion(Point::new(x, y), buttons, msec)
    }

    #[test]
    fn pure_motion_coalesces_but_button_edges_do_not() {
        let hub = InputHub::new();
        let mut batch = InlinePacketBatch::empty();
        batch.push(motion(10, 10, 1, 0));
        batch.push(motion(11, 11, 1, 1));
        batch.push(motion(12, 12, 1, 2));
        hub.push_mouse_batch(&batch);
        assert_eq!(hub.mouse_len(), 1);
        assert_eq!(hub.pop_mouse(), Some(motion(12, 12, 1, 2)));

        let mut edges = InlinePacketBatch::empty();
        edges.push(motion(20, 20, 3, 3));
        edges.push(motion(20, 20, 1, 4));
        edges.push(motion(20, 20, 0, 5));
        hub.push_mouse_batch(&edges);
        assert_eq!(hub.mouse_len(), 3);
    }

    #[test]
    fn resize_is_never_coalesced_or_dropped() {
        let hub = InputHub::new();
        hub.notify_resize(100, 200, 0);
        hub.notify_resize(300, 400, 1);
        assert_eq!(hub.mouse_len(), 2);
        assert!(hub.pop_mouse().unwrap().is_resize);
    }

    #[test]
    fn cons_queue_is_bounded_and_readable() {
        let hub = InputHub::new();
        hub.push_cons_rune('é');
        assert_eq!(hub.cons_len(), 2);
        let mut out = [0u8; 8];
        assert_eq!(hub.read_cons(&mut out), 2);
        assert_eq!(&out[..2], "é".as_bytes());

        hub.push_cons_bytes(&[b'x'; MAX_QUEUED_CONS_BYTES + 10]);
        assert_eq!(hub.cons_len(), MAX_QUEUED_CONS_BYTES);

        assert_eq!(hub.write_consctl("rawon"), Ok(()));
        assert!(hub.raw_mode());
        assert_eq!(hub.write_consctl("rawoff"), Ok(()));
        assert!(!hub.raw_mode());
        assert_eq!(hub.write_consctl("nope"), Err("unknown consctl command"));
    }

    #[test]
    fn read_mouse_49b_encodes_one_record() {
        let hub = InputHub::new();
        hub.notify_resize(640, 480, 9);
        let mut out = [0u8; PLAN9_MOUSE_PACKET_LEN];
        assert_eq!(hub.read_mouse_49b(&mut out), PLAN9_MOUSE_PACKET_LEN);
        assert_eq!(out[0], b'r');
        assert_eq!(&out[1..13], b"        640 ");
    }
}
