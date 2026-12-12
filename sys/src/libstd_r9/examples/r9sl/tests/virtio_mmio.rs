#![forbid(unsafe_code)]

mod support;

use r9sl::mmio::*;
use r9sl::virtio::{Console, VecConsole};
use support::{BASE, Harness};

#[test]
fn virtio_mmio_v2_handshake_and_register_bank() {
    let mut h = Harness::new(1 << 20);
    let console = VecConsole::new();
    let index = h.add(BASE, Console::new(console), 7);

    assert_eq!(h.read_reg(BASE, MAGIC_VALUE), 0x7472_6976);
    assert_eq!(h.read_reg(BASE, VERSION), 2);
    assert_eq!(h.read_reg(BASE, DEVICE_ID), 3);
    assert_eq!(h.read_reg(BASE, VENDOR_ID), 0x7239_736c);

    let (features, _) = h.handshake(BASE, &[8, 8]);
    assert_eq!(features & (1u64 << 32), 1u64 << 32);
    assert_eq!(
        h.status(BASE),
        STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK | STATUS_DRIVER_OK
    );
    assert_eq!(h.bus.status(index), Some(15));
    assert_eq!(h.bus.queue_ready(index, 0), Some(true));
    assert_eq!(h.bus.queue_ready(index, 1), Some(true));
    assert_eq!(h.bus.queue_ready(index, 2), Some(false));
    assert_eq!(h.bus.len(), 1);
    assert_eq!(h.bus.regions()[0].base, BASE);
    assert_eq!(h.bus.regions()[0].irq, 7);
    assert_eq!(h.bus.regions()[0].name, "virtio-console");
}

#[test]
fn status_transitions_are_checked() {
    let mut h = Harness::new(1 << 20);
    h.add(BASE, Console::new(VecConsole::new()), 1);
    h.write_reg(BASE, STATUS, 0);
    h.write_reg(BASE, STATUS, 2);
    assert_ne!(h.status(BASE) & STATUS_FAILED, 0, "DRIVER without ACKNOWLEDGE fails");
    h.write_reg(BASE, STATUS, 0);
    h.write_reg(BASE, STATUS, 1);
    h.write_reg(BASE, STATUS, 1 | 2 | 4);
    assert_ne!(h.status(BASE) & STATUS_FAILED, 0, "DRIVER_OK without FEATURES_OK fails");
}

#[test]
fn queue_and_bus_accesses_are_validated() {
    let mut h = Harness::new(1 << 20);
    let index = h.add(BASE, Console::new(VecConsole::new()), 1);
    h.handshake(BASE, &[8, 8]);
    let support::Harness { vm, bus, .. } = &mut h;
    let mem = vm.memory_mut();
    assert!(matches!(
        bus.read(0xdead_0000, 4, mem),
        Err(r9sl::virtio::VirtioError::Unmapped { .. })
    ));
    assert!(matches!(bus.read(BASE + 1, 4, mem), Err(r9sl::virtio::VirtioError::Unaligned { .. })));
    assert!(matches!(bus.read(BASE + 1, 1, mem), Err(r9sl::virtio::VirtioError::BadAccess { .. })));
    assert!(matches!(
        bus.read(BASE + 0x10, 1, mem),
        Err(r9sl::virtio::VirtioError::BadAccess { .. })
    ));
    assert!(bus.inject(index, b"", mem).is_ok());
}
