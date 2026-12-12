#![forbid(unsafe_code)]

mod support;

use r9sl::mem::GuestMemory;
use r9sl::virtio::queue::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
use r9sl::virtio::{Console, VecConsole};
use support::{BASE, Harness};

#[test]
fn console_transmits_and_receives_text_over_queues() {
    let mut h = Harness::new(1 << 20);
    let console = VecConsole::new();
    let handle = console.clone();
    h.add(BASE, Console::new(console), 5);
    let (_, layouts) = h.handshake(BASE, &[8, 8]);
    let txq = layouts[1];
    let rxq = layouts[0];

    let text = b"hello from the r9sl guest\n";
    let tx = h.buffer(text.len());
    h.vm.memory_mut().write_bytes(tx, text).unwrap();
    h.set_desc(&txq, 0, tx, text.len() as u32, 0, 0);
    h.push_avail(&txq, 0);
    h.notify(BASE, 1);

    assert_eq!(handle.bytes(), text);
    assert_eq!(h.used(&txq), (1, 0, text.len() as u32));
    assert_ne!(h.interrupt_status(BASE) & 1, 0, "used-ring interrupt rose");
    assert_eq!(h.vm.irqs(), &[5]);
    h.ack_interrupt(BASE, 1);
    assert_eq!(h.interrupt_status(BASE), 0);

    let rx = h.buffer(64);
    h.set_desc(&rxq, 0, rx, 64, VIRTQ_DESC_F_WRITE, 0);
    h.push_avail(&rxq, 0);
    h.inject(0, b"host to guest");

    let mut got = [0u8; 13];
    h.vm.memory().read_bytes(rx, &mut got).unwrap();
    assert_eq!(&got, b"host to guest");
    assert_eq!(h.used(&rxq), (1, 0, 13));
}

#[test]
fn a_chain_can_span_descriptors() {
    let mut h = Harness::new(1 << 20);
    let console = VecConsole::new();
    let handle = console.clone();
    h.add(BASE, Console::new(console), 1);
    let (_, layouts) = h.handshake(BASE, &[8, 8]);
    let txq = layouts[1];

    let first = h.buffer(5);
    let second = h.buffer(6);
    h.vm.memory_mut().write_bytes(first, b"hello").unwrap();
    h.vm.memory_mut().write_bytes(second, b" world").unwrap();
    h.set_desc(&txq, 0, first, 5, VIRTQ_DESC_F_NEXT, 1);
    h.set_desc(&txq, 1, second, 6, 0, 0);
    h.push_avail(&txq, 0);
    h.notify(BASE, 1);
    assert_eq!(handle.bytes(), b"hello world");
    assert_eq!(h.used(&txq), (1, 0, 11));
}
