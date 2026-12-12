#![allow(dead_code)]

use r9sl::mem::{GuestMemory, VecMemory};
use r9sl::mmio::{
    DEVICE_FEATURES, DEVICE_FEATURES_SEL, DRIVER_FEATURES, DRIVER_FEATURES_SEL, INTERRUPT_ACK,
    INTERRUPT_STATUS, MmioBus, QUEUE_DESC_HIGH, QUEUE_DESC_LOW, QUEUE_DEVICE_HIGH,
    QUEUE_DEVICE_LOW, QUEUE_DRIVER_HIGH, QUEUE_DRIVER_LOW, QUEUE_NOTIFY, QUEUE_NUM, QUEUE_NUM_MAX,
    QUEUE_READY, QUEUE_SEL, STATUS, STATUS_ACKNOWLEDGE, STATUS_DRIVER, STATUS_DRIVER_OK,
    STATUS_FAILED, STATUS_FEATURES_OK,
};
use r9sl::virtio::{HostInput, VirtioDevice};
use r9sl::vm_dev::{MockVmBackend, VmExit};

pub const BASE: u64 = 0x0a00_0000;
pub const BASE2: u64 = BASE + 0x1000;

#[derive(Clone, Copy, Debug)]
pub struct QueueLayout {
    pub index: u16,
    pub size: u16,
    pub desc: u64,
    pub driver: u64,
    pub device: u64,
}

pub struct Harness {
    pub vm: MockVmBackend,
    pub bus: MmioBus,
    pub bump: u64,
}

impl Harness {
    pub fn new(mem_size: u64) -> Self {
        Self { vm: MockVmBackend::new(mem_size).unwrap(), bus: MmioBus::new(), bump: 0x10_000 }
    }

    pub fn add<D: VirtioDevice + 'static>(&mut self, base: u64, device: D, irq: u32) -> usize {
        self.bus.add(base, device, irq).unwrap()
    }

    fn alloc(&mut self, len: u64, align: u64) -> u64 {
        let at = (self.bump + align - 1) & !(align - 1);
        self.bump = at + len + 0x1000;
        at
    }

    fn service(&mut self) -> Option<u64> {
        let exit = self.vm.pop_exit().unwrap_or_else(|| panic!("no exit queued"));
        let Harness { vm, bus, .. } = self;
        let value = match exit {
            VmExit::MmioWrite { gpa, size, value } => {
                bus.write(gpa, size, value, vm.memory_mut())
                    .unwrap_or_else(|e| panic!("MMIO write {gpa:#x}: {e}"));
                None
            }
            VmExit::MmioRead { gpa, size } => Some(
                bus.read(gpa, size, vm.memory_mut())
                    .unwrap_or_else(|e| panic!("MMIO read {gpa:#x}: {e}")),
            ),
            other => panic!("unexpected exit {other:?}"),
        };
        for irq in bus.take_irqs() {
            vm.note_irq(irq);
        }
        value
    }

    pub fn write(&mut self, gpa: u64, value: u32) {
        self.vm.push_exit(VmExit::MmioWrite { gpa, size: 4, value: u64::from(value) });
        self.service();
    }

    pub fn read(&mut self, gpa: u64) -> u32 {
        self.vm.push_exit(VmExit::MmioRead { gpa, size: 4 });
        self.service().expect("MMIO read produced no value") as u32
    }

    pub fn write_reg(&mut self, base: u64, reg: u64, value: u32) {
        self.write(base + reg, value);
    }

    pub fn read_reg(&mut self, base: u64, reg: u64) -> u32 {
        self.read(base + reg)
    }

    pub fn read_bytes(&mut self, gpa: u64, size: u8) -> u64 {
        self.vm.push_exit(VmExit::MmioRead { gpa, size });
        self.service().expect("MMIO read produced no value")
    }

    pub fn write_bytes(&mut self, gpa: u64, size: u8, value: u64) {
        self.vm.push_exit(VmExit::MmioWrite { gpa, size, value });
        self.service();
    }

    pub fn status(&mut self, base: u64) -> u8 {
        self.read_reg(base, STATUS) as u8
    }

    pub fn setup_queue(&mut self, index: u16, size: u16) -> QueueLayout {
        let desc = self.alloc(u64::from(size) * 16, 16);
        let driver = self.alloc(6 + u64::from(size) * 2, 4);
        let device = self.alloc(6 + u64::from(size) * 8, 4);
        self.vm.memory_mut().write_u16(driver, 0).unwrap();
        self.vm.memory_mut().write_u16(driver + 2, 0).unwrap();
        self.vm.memory_mut().write_u16(device, 0).unwrap();
        self.vm.memory_mut().write_u16(device + 2, 0).unwrap();
        QueueLayout { index, size, desc, driver, device }
    }

    pub fn configure_queue(&mut self, base: u64, layout: &QueueLayout) {
        self.write_reg(base, QUEUE_SEL, u32::from(layout.index));
        assert!(self.read_reg(base, QUEUE_NUM_MAX) >= u32::from(layout.size));
        self.write_reg(base, QUEUE_NUM, u32::from(layout.size));
        self.write_reg(base, QUEUE_DESC_LOW, layout.desc as u32);
        self.write_reg(base, QUEUE_DESC_HIGH, (layout.desc >> 32) as u32);
        self.write_reg(base, QUEUE_DRIVER_LOW, layout.driver as u32);
        self.write_reg(base, QUEUE_DRIVER_HIGH, (layout.driver >> 32) as u32);
        self.write_reg(base, QUEUE_DEVICE_LOW, layout.device as u32);
        self.write_reg(base, QUEUE_DEVICE_HIGH, (layout.device >> 32) as u32);
        self.write_reg(base, QUEUE_READY, 1);
        assert_eq!(self.read_reg(base, QUEUE_READY), 1);
    }

    /// The ACKNOWLEDGE -> DRIVER -> FEATURES_OK -> DRIVER_OK handshake,
    /// configuring one queue per size in `sizes`.
    pub fn handshake(&mut self, base: u64, sizes: &[u16]) -> (u64, Vec<QueueLayout>) {
        self.write_reg(base, STATUS, 0);
        assert_eq!(self.read_reg(base, STATUS), 0);
        self.write_reg(base, STATUS, u32::from(STATUS_ACKNOWLEDGE));
        assert_eq!(self.read_reg(base, STATUS), u32::from(STATUS_ACKNOWLEDGE));
        self.write_reg(base, STATUS, u32::from(STATUS_ACKNOWLEDGE | STATUS_DRIVER));
        assert_eq!(self.read_reg(base, STATUS), u32::from(STATUS_ACKNOWLEDGE | STATUS_DRIVER));

        self.write_reg(base, DEVICE_FEATURES_SEL, 0);
        let low = u64::from(self.read_reg(base, DEVICE_FEATURES));
        self.write_reg(base, DEVICE_FEATURES_SEL, 1);
        let high = u64::from(self.read_reg(base, DEVICE_FEATURES));
        let features = low | (high << 32);
        assert_ne!(features & (1u64 << 32), 0, "VIRTIO_F_VERSION_1 is offered");

        self.write_reg(base, DRIVER_FEATURES_SEL, 0);
        self.write_reg(base, DRIVER_FEATURES, low as u32);
        self.write_reg(base, DRIVER_FEATURES_SEL, 1);
        self.write_reg(base, DRIVER_FEATURES, high as u32);
        let status = STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK;
        self.write_reg(base, STATUS, u32::from(status));
        let got = self.status(base);
        assert_eq!(got & STATUS_FEATURES_OK, STATUS_FEATURES_OK);
        assert_eq!(got & STATUS_FAILED, 0, "FEATURES_OK was accepted");

        let mut layouts = Vec::new();
        for (index, &size) in sizes.iter().enumerate() {
            let layout = self.setup_queue(index as u16, size);
            self.configure_queue(base, &layout);
            layouts.push(layout);
        }
        let status = status | STATUS_DRIVER_OK;
        self.write_reg(base, STATUS, u32::from(status));
        assert_eq!(self.status(base), status);
        (features, layouts)
    }

    pub fn buffer(&mut self, len: usize) -> u64 {
        self.alloc(len as u64, 8)
    }

    pub fn set_desc(
        &mut self,
        layout: &QueueLayout,
        slot: u16,
        addr: u64,
        len: u32,
        flags: u16,
        next: u16,
    ) {
        let at = layout.desc + u64::from(slot) * 16;
        self.vm.memory_mut().write_u64(at, addr).unwrap();
        self.vm.memory_mut().write_u32(at + 8, len).unwrap();
        self.vm.memory_mut().write_u16(at + 12, flags).unwrap();
        self.vm.memory_mut().write_u16(at + 14, next).unwrap();
    }

    pub fn push_avail(&mut self, layout: &QueueLayout, head: u16) {
        let idx = self.vm.memory().read_u16(layout.driver + 2).unwrap();
        let slot = idx % layout.size;
        self.vm.memory_mut().write_u16(layout.driver + 4 + u64::from(slot) * 2, head).unwrap();
        self.vm.memory_mut().write_u16(layout.driver + 2, idx.wrapping_add(1)).unwrap();
    }

    pub fn notify(&mut self, base: u64, queue: u16) {
        self.write_reg(base, QUEUE_NOTIFY, u32::from(queue));
    }

    pub fn used(&self, layout: &QueueLayout) -> (u16, u32, u32) {
        let idx = self.vm.memory().read_u16(layout.device + 2).unwrap();
        let slot = idx.wrapping_sub(1) % layout.size;
        let at = layout.device + 4 + u64::from(slot) * 8;
        let id = self.vm.memory().read_u32(at).unwrap();
        let len = self.vm.memory().read_u32(at + 4).unwrap();
        (idx, id, len)
    }

    pub fn ack_interrupt(&mut self, base: u64, bits: u32) {
        self.write_reg(base, INTERRUPT_ACK, bits);
    }

    pub fn interrupt_status(&mut self, base: u64) -> u32 {
        self.read_reg(base, INTERRUPT_STATUS)
    }

    pub fn inject(&mut self, index: usize, data: &[u8]) {
        let Harness { vm, bus, .. } = self;
        bus.inject(index, data, vm.memory_mut()).unwrap();
        for irq in bus.take_irqs() {
            vm.note_irq(irq);
        }
    }

    pub fn inject_host(&mut self, index: usize, input: &HostInput) {
        let Harness { vm, bus, .. } = self;
        bus.inject_host(index, input, vm.memory_mut()).unwrap();
        for irq in bus.take_irqs() {
            vm.note_irq(irq);
        }
    }
}

pub fn read_u16(mem: &VecMemory, gpa: u64) -> u16 {
    mem.read_u16(gpa).unwrap()
}

pub fn read_u32(mem: &VecMemory, gpa: u64) -> u32 {
    mem.read_u32(gpa).unwrap()
}
