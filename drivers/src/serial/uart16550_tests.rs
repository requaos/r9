//! Mock UartIo tests for the shared 16550 UART driver.

use core::cell::RefCell;
use std::collections::VecDeque;

use crate::uart16550::{
    FCR_CLEAR_RX, FCR_CLEAR_TX, FCR_ENABLE, IER_RDI, IER_UUE, IIR_BUSY_DETECT, IIR_RDA, IIR_RLS,
    LCR_8N1, LCR_DLAB, LSR_DR, LSR_THRE, REG_IER_DLM, REG_IIR_FCR, REG_LCR, REG_LSR,
    REG_RBR_THR_DLL, REG_USR, Uart16550, UartConfig, UartIo, UartKind,
};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockUart {
    regs: RefCell<[u32; 32]>,
    rx: RefCell<VecDeque<u8>>,
    log: RefCell<Vec<Op>>,
}

impl MockUart {
    fn new() -> Self {
        Self {
            regs: RefCell::new([0; 32]),
            rx: RefCell::new(VecDeque::new()),
            log: RefCell::new(Vec::new()),
        }
    }

    fn set(&self, reg: usize, val: u32) {
        self.regs.borrow_mut()[reg] = val;
    }

    fn get(&self, reg: usize) -> u32 {
        self.regs.borrow()[reg]
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }

    fn push_rx(&self, bytes: &[u8]) {
        self.rx.borrow_mut().extend(bytes.iter().copied());
        if !bytes.is_empty() {
            self.regs.borrow_mut()[REG_LSR] |= LSR_DR;
        }
    }
}

impl UartIo for MockUart {
    fn read_reg(&self, reg_index: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(reg_index));
        if reg_index == REG_RBR_THR_DLL {
            let popped = self.rx.borrow_mut().pop_front();
            if let Some(b) = popped {
                if self.rx.borrow().is_empty() {
                    self.regs.borrow_mut()[REG_LSR] &= !LSR_DR;
                }
                return u32::from(b);
            }
        }
        self.regs.borrow()[reg_index]
    }

    fn write_reg(&self, reg_index: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(reg_index, val));
        self.regs.borrow_mut()[reg_index] = val;
    }
}

fn cfg(kind: UartKind, clock_hz: Option<u32>, baud: u32, preserve_baud: bool) -> UartConfig {
    UartConfig { kind, clock_hz, baud, preserve_baud }
}

fn assert_divisor(io: &MockUart, expected: u32) {
    let log = io.log();
    let dlab = log.iter().position(|op| *op == Op::Write(REG_LCR, LCR_DLAB)).unwrap();
    let dll = log.iter().position(|op| *op == Op::Write(REG_RBR_THR_DLL, expected & 0xFF)).unwrap();
    let dlm = log.iter().position(|op| *op == Op::Write(REG_IER_DLM, expected >> 8)).unwrap();
    let restore = log
        .iter()
        .enumerate()
        .skip(dlm + 1)
        .find(|(_, op)| **op == Op::Write(REG_LCR, LCR_8N1))
        .map(|(i, _)| i)
        .unwrap();
    assert!(dlab < dll && dll < dlm && dlm < restore, "bad DLAB sequence: {log:?}");
}

#[test]
fn divisor_math_and_dlab_sequence() {
    let io = MockUart::new();
    let uart =
        Uart16550::new(&io, cfg(UartKind::Standard16550, Some(24_000_000), 1_500_000, false));
    uart.init().unwrap();
    assert_divisor(&io, 1);
    assert!(io.log().contains(&Op::Write(REG_IIR_FCR, FCR_ENABLE | FCR_CLEAR_RX | FCR_CLEAR_TX)));

    let io2 = MockUart::new();
    let uart2 =
        Uart16550::new(&io2, cfg(UartKind::Standard16550, Some(14_745_600), 115_200, false));
    uart2.init().unwrap();
    assert_divisor(&io2, 8);
}

#[test]
fn preserve_baud_skips_dlab_and_divisor() {
    let io = MockUart::new();
    let uart = Uart16550::new(&io, cfg(UartKind::Standard16550, Some(24_000_000), 1_500_000, true));
    uart.init().unwrap();
    let log = io.log();
    assert!(
        !log.iter().any(|op| matches!(op, Op::Write(r, v) if *r == REG_LCR && *v & LCR_DLAB != 0))
    );
    assert!(!log.iter().any(|op| matches!(op, Op::Write(r, _) if *r == REG_RBR_THR_DLL)));
    assert!(log.contains(&Op::Write(REG_LCR, LCR_8N1)));
    assert!(log.contains(&Op::Write(REG_IER_DLM, IER_RDI)));
}

#[test]
fn xscale_pxa_preserves_uue() {
    let io = MockUart::new();
    io.set(REG_IER_DLM, IER_UUE);
    let uart = Uart16550::new(&io, cfg(UartKind::XScalePxa, Some(14_745_600), 115_200, false));
    uart.init().unwrap();
    assert_eq!(io.get(REG_IER_DLM), IER_UUE | IER_RDI);
    assert_divisor(&io, 8);

    io.set(REG_IER_DLM, IER_UUE | 0x02);
    uart.disable_irq().unwrap();
    assert_eq!(io.get(REG_IER_DLM), IER_UUE | 0x02);
    uart.enable_irq().unwrap();
    assert_eq!(io.get(REG_IER_DLM), IER_UUE | IER_RDI | 0x02);
    uart.set_rx_irq(false).unwrap();
    assert_eq!(io.get(REG_IER_DLM) & IER_UUE, IER_UUE);

    let io2 = MockUart::new();
    let uart2 = Uart16550::new(&io2, cfg(UartKind::XScalePxa, Some(14_745_600), 115_200, false));
    uart2.init().unwrap();
    assert_eq!(io2.get(REG_IER_DLM) & (IER_UUE | IER_RDI), IER_UUE | IER_RDI);
}

#[test]
fn designware_busy_detect_and_irq_codes() {
    let io = MockUart::new();
    io.set(REG_USR, 1);
    let uart =
        Uart16550::new(&io, cfg(UartKind::DesignWareApb, Some(24_000_000), 1_500_000, false));
    uart.init().unwrap();
    let log = io.log();
    for (i, op) in log.iter().enumerate() {
        if matches!(op, Op::Write(r, _) if *r == REG_LCR) {
            assert!(
                i > 0 && log[i - 1] == Op::Read(REG_USR),
                "LCR write without USR poll: {log:?}"
            );
        }
    }
    assert!(log.contains(&Op::Write(REG_LCR, LCR_DLAB)));
    assert_divisor(&io, 1);

    let io_timeout = MockUart::new();
    let uart_timeout = Uart16550::new(
        &io_timeout,
        cfg(UartKind::DesignWareApb, Some(24_000_000), 1_500_000, false),
    );
    assert!(uart_timeout.init().is_err());
    assert!(io_timeout.log().contains(&Op::Read(REG_USR)));

    io.clear_log();
    io.set(REG_IIR_FCR, IIR_BUSY_DETECT);
    let mut called = 0;
    uart.handle_irq(|_| called += 1);
    assert_eq!(called, 0);
    assert_eq!(io.log(), vec![Op::Read(REG_IIR_FCR), Op::Read(REG_USR)]);

    let io_rls = MockUart::new();
    io_rls.push_rx(&[0xAA, 0xBB]);
    io_rls.set(REG_IIR_FCR, IIR_RLS);
    let uart_rls = Uart16550::new(&io_rls, cfg(UartKind::Standard16550, None, 115_200, true));
    let mut got = Vec::new();
    uart_rls.handle_irq(|b| got.push(b));
    assert_eq!(got, [0xAA, 0xBB]);
    let rls_log = io_rls.log();
    let iir = rls_log.iter().position(|op| *op == Op::Read(REG_IIR_FCR)).unwrap();
    let lsr = rls_log.iter().position(|op| *op == Op::Read(REG_LSR)).unwrap();
    let rbr = rls_log.iter().position(|op| *op == Op::Read(REG_RBR_THR_DLL)).unwrap();
    assert!(iir < lsr && lsr < rbr, "line status not read before drain: {rls_log:?}");
}

#[test]
fn putb_bounded_timeout_and_success() {
    let io = MockUart::new();
    let uart = Uart16550::new(&io, cfg(UartKind::Standard16550, None, 115_200, true));
    assert!(uart.putb(0x55).is_err());
    assert!(!io.log().iter().any(|op| matches!(op, Op::Write(r, _) if *r == REG_RBR_THR_DLL)));

    io.set(REG_LSR, LSR_THRE);
    io.clear_log();
    uart.putb(0x41).unwrap();
    let log = io.log();
    assert_eq!(log.first(), Some(&Op::Read(REG_LSR)));
    assert_eq!(log.last(), Some(&Op::Write(REG_RBR_THR_DLL, 0x41)));
}

#[test]
fn try_getb_and_irq_rx_drain() {
    let io = MockUart::new();
    let uart = Uart16550::new(&io, cfg(UartKind::Standard16550, None, 115_200, true));
    assert_eq!(uart.try_getb(), None);

    io.set(REG_LSR, LSR_DR);
    io.set(REG_RBR_THR_DLL, 0x5A);
    io.clear_log();
    assert_eq!(uart.try_getb(), Some(0x5A));
    assert_eq!(io.log(), vec![Op::Read(REG_LSR), Op::Read(REG_RBR_THR_DLL)]);

    let io_fifo = MockUart::new();
    io_fifo.push_rx(b"hello");
    io_fifo.set(REG_IIR_FCR, IIR_RDA);
    let uart_fifo = Uart16550::new(&io_fifo, cfg(UartKind::Standard16550, None, 115_200, true));
    let mut got = Vec::new();
    uart_fifo.handle_irq(|b| got.push(b));
    assert_eq!(got.as_slice(), b"hello");
    assert_eq!(uart_fifo.try_getb(), None);
}
