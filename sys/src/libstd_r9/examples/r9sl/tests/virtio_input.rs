#![forbid(unsafe_code)]

mod support;

use r9_draw::{BUTTON_1, BUTTON_3, KeyEvent, MouseEvent, Point};
use r9sl::mem::GuestMemory;
use r9sl::virtio::input::{
    BTN_LEFT, BTN_RIGHT, CFG_ID_NAME, EV_KEY, EV_REL, EV_SYN, InputEvent, KEY_1, KEY_A, REL_X,
    REL_Y, SYN_REPORT,
};
use r9sl::virtio::queue::VIRTQ_DESC_F_WRITE;
use r9sl::virtio::{HostInput, Input};
use support::{BASE, Harness};

fn events(mem: &r9sl::mem::VecMemory, gpa: u64, len: usize) -> Vec<InputEvent> {
    let mut bytes = vec![0u8; len];
    mem.read_bytes(gpa, &mut bytes).unwrap();
    bytes.chunks_exact(8).filter_map(InputEvent::decode).collect()
}

#[test]
fn key_and_mouse_events_become_evdev_records() {
    let mut h = Harness::new(1 << 20);
    h.add(BASE, Input::new(), 3);
    let (_, layouts) = h.handshake(BASE, &[8, 8]);
    let q = layouts[0];

    let key_buf = h.buffer(64);
    h.set_desc(&q, 0, key_buf, 64, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 0);
    h.inject_host(0, &HostInput::Key(KeyEvent::down('a')));
    assert_eq!(h.used(&q), (1, 0, 16));
    assert_eq!(
        events(h.vm.memory(), key_buf, 16),
        vec![InputEvent::new(EV_KEY, KEY_A, 1), InputEvent::new(EV_SYN, SYN_REPORT, 0),]
    );

    let up_buf = h.buffer(64);
    h.set_desc(&q, 1, up_buf, 64, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 1);
    h.inject_host(0, &HostInput::Key(KeyEvent::up('a')));
    assert_eq!(events(h.vm.memory(), up_buf, 16)[0], InputEvent::new(EV_KEY, KEY_A, 0));

    let mouse_buf = h.buffer(128);
    h.set_desc(&q, 2, mouse_buf, 128, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 2);
    h.inject_host(
        0,
        &HostInput::Mouse(MouseEvent {
            xy: Point::new(10, 20),
            buttons: BUTTON_1,
            msec: 1,
            resized: false,
        }),
    );
    let (_, _, mouse_len) = h.used(&q);
    assert_eq!(
        events(h.vm.memory(), mouse_buf, mouse_len as usize),
        vec![
            InputEvent::new(EV_REL, REL_X, 10),
            InputEvent::new(EV_REL, REL_Y, 20),
            InputEvent::new(EV_KEY, BTN_LEFT, 1),
            InputEvent::new(EV_SYN, SYN_REPORT, 0),
        ]
    );

    let release_buf = h.buffer(128);
    h.set_desc(&q, 3, release_buf, 128, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&q, 3);
    h.inject_host(
        0,
        &HostInput::Mouse(MouseEvent {
            xy: Point::new(10, 20),
            buttons: BUTTON_3,
            msec: 2,
            resized: false,
        }),
    );
    let (_, _, release_len) = h.used(&q);
    assert_eq!(
        events(h.vm.memory(), release_buf, release_len as usize),
        vec![
            InputEvent::new(EV_KEY, BTN_LEFT, 0),
            InputEvent::new(EV_KEY, BTN_RIGHT, 1),
            InputEvent::new(EV_SYN, SYN_REPORT, 0),
        ]
    );
}

#[test]
fn input_config_describes_the_device_name_and_ev_bits() {
    let mut h = Harness::new(1 << 20);
    h.add(BASE, Input::new(), 1);
    h.handshake(BASE, &[8, 8]);

    h.write_bytes(BASE + 0x100, 1, u64::from(CFG_ID_NAME));
    assert_eq!(h.read_bytes(BASE + 0x102, 1), 10);

    h.write_bytes(BASE + 0x100, 1, 0x11);
    h.write_bytes(BASE + 0x101, 1, u64::from(EV_KEY));
    assert_eq!(h.read_bytes(BASE + 0x102, 1), 128);
    let bitmap = h.read_bytes(BASE + 0x100 + 8, 8).to_le_bytes();
    assert_ne!(bitmap[KEY_A as usize / 8] & (1 << (KEY_A % 8)), 0);
    assert_ne!(bitmap[KEY_1 as usize / 8] & (1 << (KEY_1 % 8)), 0);
}
