// Racy to start.

use core::cell::SyncUnsafeCell;
use port::console::{Console, Uart};
#[cfg(not(test))]
use port::println;

use crate::pio;
use crate::uart16550;
use crate::uart16550::COM1;

const SCR: u16 = 7;

/// COM1's architectural ISA IRQ line.  The GSI it routes to is resolved
/// through the MADT IntSrcOverride fold at arm time — never hardcoded
/// (ioapic.rs's zero-hardcode rule).
#[cfg(dev_exec)]
const COM1_ISA_IRQ: u32 = 4;

struct Uart16550 {
    port: u16,
}

impl Uart for Uart16550 {
    fn putb(&self, b: u8) {
        uart16550::putb(self.port, b);
    }
}

/// Register COM1 as the console uart, in the aarch64 tolerant shape: a
/// scratch-register probe before publishing — a readback mismatch means
/// no 16550 at COM1 (a machine-model surprise), printed loudly with the
/// console left unset rather than a silent garbage sink.
pub fn init() {
    Console::set_uart(|| {
        // SAFETY: port I/O to the fixed architectural COM1 offsets —
        // non-destructive scratch-register readback; the same fixed
        // platform fact every q35 invocation carries.
        unsafe {
            pio::outb(COM1 + SCR, 0x5a);
            let got = pio::inb(COM1 + SCR);
            pio::outb(COM1 + SCR, 0);
            if got != 0x5a {
                println!("can't initialise uart: no 16550 at COM1 (scratch readback)");
                return Err("no 16550 at COM1");
            }
        }
        // 16550A FIFO mode: 16-byte RX/TX.  Without this QEMU models an
        // 8250 one-byte RBR and a TCG feed burst overruns it before the
        // tick/IRQ can drain.
        uart16550::enable_fifo(COM1);
        static CONS: SyncUnsafeCell<Uart16550> = SyncUnsafeCell::new(Uart16550 { port: COM1 });
        // SAFETY: set_uart runs once at platform init (boot context on
        // CPU 0, IRQs masked, before start_aps brings up any second CPU);
        // the cell is written before its address escapes and the
        // published &'static dyn Uart only ever reads it.
        Ok(unsafe { &mut *CONS.get() })
    });
}

/// Arm COM1's RX interrupt (dev_exec): IER.RDA first, then the IOAPIC
/// RTE — whose unmask write is last, inside the pre-sti arming window.
/// The ISA IRQ 4 source is folded through the MADT IntSrcOverride table
/// (identity on q35 today) exactly as the PCI binds route their GSIs.
/// The 16550 line is level-sensitive (qemu raises it while its FIFO
/// holds bytes), so the RTE is armed level/active-high.
#[cfg(dev_exec)]
pub fn init_rx() {
    uart16550::init_rx_irq(COM1);
    let gsi = super::ioapic::override_applies(COM1_ISA_IRQ);
    super::ioapic::enable(gsi, uart16550::COM1_VECTOR, true);
}
