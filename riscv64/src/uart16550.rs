use core::convert::TryInto;
use core::fmt::Error;
use core::fmt::Write;

use port::console::Uart;
use port::fdt::RegBlock;

pub struct Uart16550 {
    pub ns16550a_reg: RegBlock,
}

impl Write for Uart16550 {
    fn write_str(&mut self, out: &str) -> Result<(), Error> {
        for c in out.bytes() {
            self.put(c);
        }
        Ok(())
    }
}

impl Uart for Uart16550 {
    fn putb(&self, b: u8) {
        let ptr = self.ns16550a_reg.addr as *mut u8;
        // SAFETY: `addr` is the UART's MMIO base from the DTB; offset 0 is
        // the transmit holding register, and a volatile store is the
        // device access the hardware requires.
        unsafe {
            ptr.add(0).write_volatile(b);
        }
    }
}

impl Uart16550 {
    pub fn new(ns16550a_reg: RegBlock) -> Self {
        Uart16550 { ns16550a_reg }
    }

    pub fn init(&mut self, baud: u32) {
        let ptr = self.ns16550a_reg.addr as *mut u8;
        // SAFETY: `addr` is the UART's MMIO base from the DTB; offsets 0-3
        // are the standard 16550 THR/IER/FCR/LCR registers written here in
        // the documented initialisation order.
        unsafe {
            let lcr = 3; // word length
            ptr.add(3).write_volatile(lcr); // set word length
            ptr.add(2).write_volatile(1); // enable FIFO
            ptr.add(1).write_volatile(1); // enable receiver interrupts
            let divisor: u16 = (2_227_900 / (baud * 16)) as u16; // set baud rate
            let divisor_least: u8 = (divisor & 0xff).try_into().unwrap();
            let divisor_most: u8 = (divisor >> 8).try_into().unwrap();
            ptr.add(3).write_volatile(lcr | 1 << 7); // access DLAB
            ptr.add(0).write_volatile(divisor_least); // DLL
            ptr.add(1).write_volatile(divisor_most); // DLM
            ptr.add(3).write_volatile(lcr); // close DLAB
        }
    }

    pub fn put(&mut self, c: u8) {
        let ptr = self.ns16550a_reg.addr as *mut u8;
        // SAFETY: `addr` is the UART's MMIO base from the DTB; offset 0 is
        // the transmit holding register.
        unsafe {
            ptr.add(0).write_volatile(c);
        }
    }

    /// Enable the received-data-available interrupt after init (the DLAB
    /// divisor write shares IER and leaves RDI clear).
    pub fn enable_rx_irq(&mut self) {
        let ptr = self.ns16550a_reg.addr as *mut u8;
        // SAFETY: addr is the UART MMIO base; offset 1 is IER.
        unsafe {
            let ier = ptr.add(1).read_volatile();
            ptr.add(1).write_volatile(ier | 1);
        }
    }

    #[allow(dead_code)]
    pub fn get(&mut self) -> Option<u8> {
        let ptr = self.ns16550a_reg.addr as *mut u8;
        // SAFETY: `addr` is the UART's MMIO base from the DTB; offset 5 is
        // the line-status register and offset 0 the receive buffer.
        unsafe {
            if ptr.add(5).read_volatile() & 1 == 0 {
                None
            } else {
                Some(ptr.add(0).read_volatile())
            }
        }
    }
}
