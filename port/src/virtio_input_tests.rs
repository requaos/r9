use core::sync::atomic::Ordering;
use std::cell::RefCell;
use std::rc::Rc;

use crate::virtio::{EvdevKeymap, InputEvent, InputQueue, InputQueues, RingMem, TabletState};

#[derive(Clone)]
struct Mem(Rc<RefCell<Vec<u8>>>);

impl Mem {
    fn new(size: usize) -> Self {
        Self(Rc::new(RefCell::new(vec![0; size])))
    }

    fn write(&self, off: usize, bytes: &[u8]) {
        self.0.borrow_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }
}

impl RingMem for Mem {
    fn read_u16(&self, off: usize) -> u16 {
        u16::from_le_bytes(self.0.borrow()[off..off + 2].try_into().expect("2"))
    }
    fn read_u32(&self, off: usize) -> u32 {
        u32::from_le_bytes(self.0.borrow()[off..off + 4].try_into().expect("4"))
    }
    fn read_u64(&self, off: usize) -> u64 {
        u64::from_le_bytes(self.0.borrow()[off..off + 8].try_into().expect("8"))
    }
    fn write_u16(&self, off: usize, value: u16) {
        self.write(off, &value.to_le_bytes());
    }
    fn write_u32(&self, off: usize, value: u32) {
        self.write(off, &value.to_le_bytes());
    }
    fn write_u64(&self, off: usize, value: u64) {
        self.write(off, &value.to_le_bytes());
    }
    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

#[test]
fn event_queue_reaps_decodes_and_reposts() {
    let used = Mem::new(6 + 8 * 2);
    let event = InputQueue::new(Mem::new(16 * 2), Mem::new(6 + 2 * 2), used.clone(), 2)
        .expect("event queue");
    let buffers = vec![(Mem::new(4096), 0x4000_0000), (Mem::new(4096), 0x4000_1000)];
    let event_buffer = buffers[0].0.clone();
    let mut queues = InputQueues::new(event, buffers, Mem::new(64), 8).expect("queues");
    queues.post_all().expect("post event buffers");

    event_buffer.write_u16(0, 1);
    event_buffer.write_u16(2, 30);
    event_buffer.write_u32(4, 1);
    used.write(4, &0u32.to_le_bytes());
    used.write(8, &8u32.to_le_bytes());
    used.write(2, &1u16.to_le_bytes());
    assert_eq!(queues.poll().expect("poll"), Some(InputEvent { typ: 1, code: 30, value: 1 }));
    assert_eq!(queues.poll().expect("empty"), None);
}

#[test]
fn evdev_keys_honor_shift_control_and_release() {
    let mut map = EvdevKeymap::default();
    let key = |code, value| InputEvent { typ: 1, code, value };
    assert_eq!(map.map(key(30, 1)), Some('a'));
    assert_eq!(map.map(key(30, 0)), None);
    map.map(key(42, 1));
    assert_eq!(map.map(key(30, 1)), Some('A'));
    assert_eq!(map.map(key(2, 1)), Some('!'));
    map.map(key(42, 0));
    map.map(key(29, 1));
    assert_eq!(map.map(key(46, 1)), Some('\x03'));
    map.map(key(29, 0));
    assert_eq!(map.map(key(28, 1)), Some('\n'));
    assert_eq!(map.map(key(14, 1)), Some('\x08'));
    let letters: Vec<char> = [34, 38, 18, 49, 32, 30]
        .into_iter()
        .filter_map(|code| map.map(key(code, 1)))
        .collect();
    assert_eq!(letters, ['g', 'l', 'e', 'n', 'd', 'a']);
}

#[test]
fn tablet_scales_absolute_axes_and_plan9_buttons() {
    let mut tablet = TabletState::default();
    assert!(tablet.apply(InputEvent { typ: 3, code: 0, value: 32767 }, 1280, 800));
    assert!(tablet.apply(InputEvent { typ: 3, code: 1, value: 16384 }, 1280, 800));
    assert!(tablet.apply(InputEvent { typ: 1, code: 0x110, value: 1 }, 1280, 800));
    assert!(tablet.apply(InputEvent { typ: 1, code: 0x111, value: 1 }, 1280, 800));
    assert_eq!((tablet.x, tablet.y, tablet.buttons), (1279, 400, 5));
    tablet.apply(InputEvent { typ: 1, code: 0x110, value: 0 }, 1280, 800);
    assert_eq!(tablet.buttons, 4);
    tablet.apply(InputEvent { typ: 3, code: 0, value: -1 }, 1280, 800);
    assert_eq!(tablet.x, 0);
}
