use core::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};

use crate::bcm2711_bus::Mmio32;
use crate::bcm2711_bus::bsc::{self, Bsc};
use crate::bcm2711_bus::dma::{self, Dma, Dma4, dma4, legacy};
use crate::bcm2711_bus::spi::{self, Spi, SpiMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Read(usize, u32),
    Write(usize, u32),
}

fn writes_at(ops: &[Op], off: usize) -> Vec<u32> {
    ops.iter()
        .filter_map(|op| match *op {
            Op::Write(o, v) if o == off => Some(v),
            _ => None,
        })
        .collect()
}

fn reads_at(ops: &[Op], off: usize) -> Vec<u32> {
    ops.iter()
        .filter_map(|op| match *op {
            Op::Read(o, v) if o == off => Some(v),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// BSC mock
// ---------------------------------------------------------------------------

struct BscMock {
    ops: RefCell<Vec<Op>>,
    dlen: Cell<u32>,
    phase_tx_count: Cell<usize>,
    phase_read: Cell<bool>,
    phase_len: Cell<usize>,
    active: Cell<bool>,
    rx_delivered: Cell<usize>,
    read_data: RefCell<VecDeque<u8>>,
    force_status: Cell<Option<u32>>,
}

impl BscMock {
    fn new() -> Self {
        Self {
            ops: RefCell::new(Vec::new()),
            dlen: Cell::new(0),
            phase_tx_count: Cell::new(0),
            phase_read: Cell::new(false),
            phase_len: Cell::new(0),
            active: Cell::new(false),
            rx_delivered: Cell::new(0),
            read_data: RefCell::new(VecDeque::new()),
            force_status: Cell::new(None),
        }
    }

    fn with_read_data(data: &[u8]) -> Self {
        let mock = Self::new();
        mock.read_data.borrow_mut().extend(data.iter().copied());
        mock
    }

    fn set_force_status(&self, status: Option<u32>) {
        self.force_status.set(status);
    }

    fn ops(&self) -> Vec<Op> {
        self.ops.borrow().clone()
    }

    fn clear_log(&self) {
        self.ops.borrow_mut().clear();
    }
}

impl Mmio32 for BscMock {
    fn read32(&self, off: usize) -> u32 {
        let val = if off == bsc::S {
            if let Some(v) = self.force_status.get() {
                v
            } else if !self.active.get() {
                0
            } else if self.phase_read.get() {
                if self.rx_delivered.get() < self.phase_len.get() {
                    bsc::S_RXD
                } else {
                    bsc::S_DONE
                }
            } else if self.phase_tx_count.get() < self.phase_len.get() {
                bsc::S_TA | bsc::S_TXD
            } else {
                bsc::S_DONE
            }
        } else if off == bsc::FIFO && self.phase_read.get() {
            self.rx_delivered.set(self.rx_delivered.get() + 1);
            u32::from(self.read_data.borrow_mut().pop_front().unwrap_or(0))
        } else {
            0
        };
        self.ops.borrow_mut().push(Op::Read(off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.ops.borrow_mut().push(Op::Write(off, val));
        match off {
            bsc::C => {
                if val & bsc::C_CLEAR != 0 {
                    self.active.set(false);
                    self.phase_tx_count.set(0);
                    self.phase_read.set(false);
                    self.phase_len.set(0);
                    self.rx_delivered.set(0);
                }
                if val & bsc::C_ST != 0 {
                    self.active.set(true);
                    self.phase_read.set(val & bsc::C_READ != 0);
                    self.phase_len.set(self.dlen.get() as usize);
                    self.rx_delivered.set(0);
                }
            }
            bsc::DLEN => self.dlen.set(val),
            bsc::FIFO => self.phase_tx_count.set(self.phase_tx_count.get() + 1),
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// BSC tests
// ---------------------------------------------------------------------------

#[test]
fn bsc_divider_math() {
    assert_eq!(bsc::bsc_divider(1_500_000_000, 100_000), Ok(15_000));
    assert_eq!(bsc::bsc_divider(1_500_000_000, 400_000), Ok(3_750));
    assert_eq!(bsc::bsc_divider(100_000_000, 3_000_000), Ok(34));
    assert_eq!(bsc::bsc_divider(4_000_000, 3_000_000), Ok(2));
    assert_eq!(bsc::bsc_divider(65_535_000, 1000), Ok(0xFFFF));
    assert_eq!(bsc::bsc_divider(0, 100_000), Err("bcm2711 bsc: zero clock rate"));
    assert_eq!(bsc::bsc_divider(50_000_000, 0), Err("bcm2711 bsc: zero clock rate"));
    assert_eq!(bsc::bsc_divider(2_000_000, 3_000_000), Err("bcm2711 bsc: scl exceeds core clock"));
    assert_eq!(bsc::bsc_divider(65_536_000, 1000), Err("bcm2711 bsc: divider out of range"));
}

#[test]
fn bsc_init_programs_divider_and_enables() {
    let mock = BscMock::new();
    let mut bus = Bsc::new(&mock);
    bus.init(1_500_000_000, 400_000).unwrap();
    assert_eq!(
        mock.ops(),
        vec![
            Op::Write(bsc::DIV, 3_750),
            Op::Write(bsc::C, bsc::C_I2CEN | bsc::C_CLEAR),
            Op::Write(bsc::S, bsc::S_DONE | bsc::S_ERR | bsc::S_CLKT),
            Op::Write(bsc::C, bsc::C_I2CEN),
        ]
    );

    mock.clear_log();
    let mut bad = Bsc::new(&mock);
    assert!(bad.init(50_000_000, 0).is_err());
    assert!(bad.init(0, 100_000).is_err());
    assert!(bad.init(50_000_000, 100).is_err());
    assert!(mock.ops().is_empty());
}

#[test]
fn bsc_write_preloads_fifo_and_handles_chunking() {
    let mock = BscMock::new();
    let mut bus = Bsc::new(&mock);
    bus.init(1_500_000_000, 100_000).unwrap();
    mock.clear_log();

    bus.write(0x68, &[0xAA, 0xBB, 0xCC, 0xDD]).unwrap();
    assert_eq!(
        mock.ops(),
        vec![
            Op::Write(bsc::C, bsc::C_I2CEN | bsc::C_CLEAR),
            Op::Write(bsc::S, bsc::S_DONE | bsc::S_ERR | bsc::S_CLKT),
            Op::Write(bsc::DLEN, 4),
            Op::Write(bsc::FIFO, 0xAA),
            Op::Write(bsc::FIFO, 0xBB),
            Op::Write(bsc::FIFO, 0xCC),
            Op::Write(bsc::FIFO, 0xDD),
            Op::Write(bsc::A, 0xD0),
            Op::Write(bsc::C, bsc::C_I2CEN | bsc::C_ST),
            Op::Read(bsc::S, bsc::S_DONE),
        ]
    );

    let data: Vec<u8> = (0..20).map(|i| (i as u8).wrapping_mul(5).wrapping_add(1)).collect();
    mock.clear_log();
    bus.write(0x50, &data).unwrap();
    let ops = mock.ops();
    assert_eq!(writes_at(&ops, bsc::A), vec![0xA0]);
    assert_eq!(writes_at(&ops, bsc::DLEN), vec![20]);
    let fifo_writes = writes_at(&ops, bsc::FIFO);
    assert_eq!(fifo_writes.len(), data.len());
    assert_eq!(fifo_writes, data.iter().map(|&b| u32::from(b)).collect::<Vec<_>>());
    let start_idx =
        ops.iter().position(|op| *op == Op::Write(bsc::C, bsc::C_I2CEN | bsc::C_ST)).unwrap();
    let preload = ops[..start_idx]
        .iter()
        .filter(|op| matches!(op, Op::Write(off, _) if *off == bsc::FIFO))
        .count();
    assert_eq!(preload, bsc::BSC_FIFO_DEPTH);
    assert!(
        ops[start_idx + 1..].iter().any(|op| matches!(op, Op::Write(off, _) if *off == bsc::FIFO))
    );
    assert_eq!(reads_at(&ops, bsc::S).last().copied(), Some(bsc::S_DONE));

    mock.clear_log();
    bus.write(0x50, &[]).unwrap();
    let ops = mock.ops();
    assert_eq!(writes_at(&ops, bsc::DLEN), vec![0]);
    assert_eq!(
        writes_at(&ops, bsc::C),
        vec![bsc::C_I2CEN | bsc::C_CLEAR, bsc::C_I2CEN | bsc::C_ST]
    );
    assert_eq!(reads_at(&ops, bsc::S), vec![bsc::S_DONE]);
}

#[test]
fn bsc_read_fifo_and_write_read() {
    let data: Vec<u8> = (0..20).map(|i| (i as u8).wrapping_add(0x30)).collect();
    let mock = BscMock::with_read_data(&data);
    let mut bus = Bsc::new(&mock);
    bus.init(1_500_000_000, 100_000).unwrap();

    mock.clear_log();
    let mut buf = [0u8; 3];
    mock.read_data.borrow_mut().clear();
    mock.read_data.borrow_mut().extend([0x11, 0x22, 0x33]);
    bus.read(0x68, &mut buf).unwrap();
    assert_eq!(buf, [0x11, 0x22, 0x33]);
    assert_eq!(
        mock.ops(),
        vec![
            Op::Write(bsc::C, bsc::C_I2CEN | bsc::C_CLEAR),
            Op::Write(bsc::S, bsc::S_DONE | bsc::S_ERR | bsc::S_CLKT),
            Op::Write(bsc::DLEN, 3),
            Op::Write(bsc::A, 0xD0),
            Op::Write(bsc::C, bsc::C_I2CEN | bsc::C_ST | bsc::C_READ),
            Op::Read(bsc::S, bsc::S_RXD),
            Op::Read(bsc::FIFO, 0x11),
            Op::Read(bsc::S, bsc::S_RXD),
            Op::Read(bsc::FIFO, 0x22),
            Op::Read(bsc::S, bsc::S_RXD),
            Op::Read(bsc::FIFO, 0x33),
            Op::Read(bsc::S, bsc::S_DONE),
        ]
    );

    mock.clear_log();
    let mut long = vec![0u8; 20];
    mock.read_data.borrow_mut().clear();
    mock.read_data.borrow_mut().extend(data.iter().copied());
    bus.read(0x50, &mut long).unwrap();
    assert_eq!(long, data);
    let ops = mock.ops();
    assert_eq!(reads_at(&ops, bsc::FIFO).len(), 20);
    assert_eq!(writes_at(&ops, bsc::DLEN), vec![20]);
    assert!(mock.read_data.borrow().is_empty());

    mock.clear_log();
    mock.read_data.borrow_mut().clear();
    mock.read_data.borrow_mut().extend([0xA1, 0xA2, 0xA3]);
    let tx = [0x01, 0x02];
    let mut rx = [0u8; 3];
    bus.write_read(0x68, &tx, &mut rx).unwrap();
    assert_eq!(rx, [0xA1, 0xA2, 0xA3]);
    let ops = mock.ops();
    assert_eq!(writes_at(&ops, bsc::DLEN), vec![2, 3]);
    assert_eq!(writes_at(&ops, bsc::A), vec![0xD0, 0xD0]);
    assert_eq!(
        writes_at(&ops, bsc::C),
        vec![
            bsc::C_I2CEN | bsc::C_CLEAR,
            bsc::C_I2CEN | bsc::C_ST,
            bsc::C_I2CEN | bsc::C_CLEAR,
            bsc::C_I2CEN | bsc::C_ST | bsc::C_READ,
        ]
    );
    assert_eq!(writes_at(&ops, bsc::FIFO), vec![1, 2]);
    assert_eq!(reads_at(&ops, bsc::FIFO).len(), 3);

    mock.clear_log();
    let mut one = [0u8; 1];
    mock.read_data.borrow_mut().push_back(0x7E);
    bus.write_read(0x68, &[], &mut one).unwrap();
    assert_eq!(one, [0x7E]);
    assert_eq!(writes_at(&mock.ops(), bsc::DLEN), vec![1]);
}

#[test]
fn bsc_nak_clock_stretch_timeout_and_validation() {
    let mock = BscMock::new();
    let mut bus = Bsc::new(&mock);
    bus.init(1_500_000_000, 100_000).unwrap();

    mock.clear_log();
    mock.set_force_status(Some(bsc::S_ERR));
    assert_eq!(bus.write(0x68, &[1]).unwrap_err(), "bcm2711 bsc: target NAK");
    assert_eq!(reads_at(&mock.ops(), bsc::S), vec![bsc::S_ERR]);

    mock.clear_log();
    mock.set_force_status(Some(bsc::S_CLKT));
    let mut rx = [0u8; 2];
    assert_eq!(bus.read(0x68, &mut rx).unwrap_err(), "bcm2711 bsc: clock stretch timeout");
    assert_eq!(reads_at(&mock.ops(), bsc::S), vec![bsc::S_CLKT]);

    mock.clear_log();
    mock.set_force_status(Some(bsc::S_DONE));
    assert_eq!(bus.read(0x68, &mut rx).unwrap_err(), "bcm2711 bsc: short read");

    mock.clear_log();
    mock.set_force_status(Some(bsc::S_TA));
    let mut limited = Bsc::with_poll_limit(&mock, 4);
    assert_eq!(limited.write(0x68, &[1]).unwrap_err(), "bcm2711 bsc: transfer timeout");
    assert_eq!(reads_at(&mock.ops(), bsc::S).len(), 4);

    mock.set_force_status(None);
    mock.clear_log();
    assert_eq!(bus.write(0x80, &[1]).unwrap_err(), "bcm2711 bsc: 7-bit address out of range");
    assert!(bus.read(0x80, &mut rx).is_err());
    assert!(bus.write_read(0x80, &[1], &mut rx).is_err());
    assert!(mock.ops().is_empty());

    mock.clear_log();
    assert!(bus.read(0x68, &mut []).is_ok());
    assert!(mock.ops().is_empty());

    mock.set_force_status(Some(bsc::S_TA));
    mock.clear_log();
    limited.set_poll_limit(2);
    assert!(limited.write(0x68, &[]).is_err());
    assert_eq!(reads_at(&mock.ops(), bsc::S).len(), 2);
}

// ---------------------------------------------------------------------------
// SPI mock
// ---------------------------------------------------------------------------

fn spi_response(tx: u8) -> u8 {
    tx.rotate_left(3) ^ 0xA5
}

struct SpiMock {
    ops: RefCell<Vec<Op>>,
    dlen: Cell<usize>,
    active: Cell<bool>,
    done: Cell<bool>,
    tx_written: Cell<usize>,
    rx_fifo: RefCell<VecDeque<u8>>,
    force_status: Cell<Option<u32>>,
}

impl SpiMock {
    fn new() -> Self {
        Self {
            ops: RefCell::new(Vec::new()),
            dlen: Cell::new(0),
            active: Cell::new(false),
            done: Cell::new(false),
            tx_written: Cell::new(0),
            rx_fifo: RefCell::new(VecDeque::new()),
            force_status: Cell::new(None),
        }
    }

    fn set_force_status(&self, status: Option<u32>) {
        self.force_status.set(status);
    }

    fn ops(&self) -> Vec<Op> {
        self.ops.borrow().clone()
    }

    fn clear_log(&self) {
        self.ops.borrow_mut().clear();
    }
}

impl Mmio32 for SpiMock {
    fn read32(&self, off: usize) -> u32 {
        let val = if off == spi::CS {
            if let Some(v) = self.force_status.get() {
                v
            } else {
                let mut s = 0;
                if !self.done.get()
                    && self.tx_written.get() < self.dlen.get()
                    && self.rx_fifo.borrow().len() < spi::SPI_FIFO_DEPTH
                {
                    s |= spi::CS_TXD;
                }
                if !self.rx_fifo.borrow().is_empty() {
                    s |= spi::CS_RXD;
                }
                if self.done.get() {
                    s |= spi::CS_DONE;
                }
                s
            }
        } else if off == spi::FIFO {
            u32::from(self.rx_fifo.borrow_mut().pop_front().unwrap_or(0))
        } else {
            0
        };
        self.ops.borrow_mut().push(Op::Read(off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.ops.borrow_mut().push(Op::Write(off, val));
        match off {
            spi::CS => {
                if val & spi::CS_CLEAR != 0 {
                    self.active.set(false);
                    self.done.set(false);
                    self.tx_written.set(0);
                    self.rx_fifo.borrow_mut().clear();
                }
                if val & spi::CS_TA != 0 {
                    self.active.set(true);
                } else {
                    self.active.set(false);
                }
            }
            spi::DLEN => self.dlen.set(val as usize),
            spi::FIFO => {
                if self.active.get()
                    && !self.done.get()
                    && self.tx_written.get() < self.dlen.get()
                    && self.rx_fifo.borrow().len() < spi::SPI_FIFO_DEPTH
                {
                    let byte = (val & 0xFF) as u8;
                    self.rx_fifo.borrow_mut().push_back(spi_response(byte));
                    let next = self.tx_written.get() + 1;
                    self.tx_written.set(next);
                    if next == self.dlen.get() {
                        self.done.set(true);
                    }
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// SPI tests
// ---------------------------------------------------------------------------

#[test]
fn spi_clock_divider_math() {
    assert_eq!(spi::spi_clock_divider(200_000_000, 10_000_000), Ok(20));
    assert_eq!(spi::spi_clock_divider(200_000_000, 16_000_000), Ok(14));
    assert_eq!(spi::spi_clock_divider(50_000_000, 25_000_000), Ok(2));
    assert_eq!(spi::spi_clock_divider(1_000_000, 4_000_000), Ok(2));
    assert_eq!(spi::spi_clock_divider(0xFFFE, 1), Ok(0xFFFE));
    assert_eq!(spi::spi_clock_divider(0, 1000), Err("bcm2711 spi: zero clock rate"));
    assert_eq!(spi::spi_clock_divider(100_000_000, 0), Err("bcm2711 spi: zero clock rate"));
    assert_eq!(spi::spi_clock_divider(0xFFFF, 1), Err("bcm2711 spi: divider out of range"));
    assert_eq!(
        spi::spi_clock_divider(1_000_000_000, 1000),
        Err("bcm2711 spi: divider out of range")
    );
}

#[test]
fn spi_init_clock_and_mode_bits() {
    assert_eq!(SpiMode::MODE0.bits(), 0);
    assert_eq!(SpiMode::MODE1.bits(), spi::CS_CPHA);
    assert_eq!(SpiMode::MODE2.bits(), spi::CS_CPOL);
    assert_eq!(SpiMode::MODE3.bits(), spi::CS_CPOL | spi::CS_CPHA);
    assert_eq!(SpiMode::new(true, false), SpiMode::MODE2);
    assert_eq!(SpiMode::default(), SpiMode::MODE0);

    let mock = SpiMock::new();
    let mut device = Spi::new(&mock);
    assert_eq!(device.set_clock(200_000_000, 10_000_000), Ok(20));
    assert_eq!(mock.ops(), vec![Op::Write(spi::CLK, 20)]);
    mock.clear_log();
    device.init(200_000_000, 20_000_000).unwrap();
    assert_eq!(mock.ops(), vec![Op::Write(spi::CLK, 10)]);

    mock.clear_log();
    assert!(device.init(200_000_000, 0).is_err());
    assert!(device.set_clock(0, 1000).is_err());
    assert!(mock.ops().is_empty());
}

#[test]
fn spi_full_duplex_fifo_transfer_modes_and_cs() {
    let mock = SpiMock::new();
    let mut device = Spi::new(&mock);
    device.init(200_000_000, 10_000_000).unwrap();
    mock.clear_log();

    let tx: Vec<u8> = (0..20).map(|i| (i as u8).wrapping_mul(7).wrapping_add(3)).collect();
    let expected: Vec<u8> = tx.iter().map(|&b| spi_response(b)).collect();
    let mut rx = vec![0u8; tx.len()];
    device.transfer(1, &tx, &mut rx, SpiMode::MODE3).unwrap();
    assert_eq!(rx, expected);

    let cfg = 1 | spi::CS_CPOL | spi::CS_CPHA;
    let ops = mock.ops();
    assert_eq!(writes_at(&ops, spi::CS), vec![cfg | spi::CS_CLEAR, cfg | spi::CS_TA, cfg]);
    assert_eq!(writes_at(&ops, spi::DLEN), vec![20]);
    let fifo_writes = writes_at(&ops, spi::FIFO);
    let fifo_reads = reads_at(&ops, spi::FIFO);
    assert_eq!(fifo_writes, tx.iter().map(|&b| u32::from(b)).collect::<Vec<_>>());
    assert_eq!(fifo_reads, expected.iter().map(|&b| u32::from(b)).collect::<Vec<_>>());
    assert!(!reads_at(&ops, spi::CS).is_empty());

    let modes =
        [(0u8, SpiMode::MODE0), (1, SpiMode::MODE1), (0, SpiMode::MODE2), (1, SpiMode::MODE3)];
    for (cs, mode) in modes {
        mock.clear_log();
        let mut rx = [0u8; 1];
        device.transfer(cs, &[0x12], &mut rx, mode).unwrap();
        assert_eq!(rx, [spi_response(0x12)]);
        let cfg = u32::from(cs) | mode.bits();
        assert_eq!(
            writes_at(&mock.ops(), spi::CS),
            vec![cfg | spi::CS_CLEAR, cfg | spi::CS_TA, cfg]
        );
    }
}

#[test]
fn spi_length_mismatch_validation_and_timeout() {
    let mock = SpiMock::new();
    let mut device = Spi::with_poll_limit(&mock, 5);
    device.init(200_000_000, 10_000_000).unwrap();

    mock.clear_log();
    device.transfer(0, &[], &mut [], SpiMode::MODE0).unwrap();
    assert!(mock.ops().is_empty());
    assert_eq!(
        device.transfer(2, &[1], &mut [0], SpiMode::MODE0).unwrap_err(),
        "bcm2711 spi: chip select out of range"
    );
    assert!(mock.ops().is_empty());

    mock.clear_log();
    let mut short_rx = vec![0u8; 3];
    device.transfer(0, &[0x40], &mut short_rx, SpiMode::MODE0).unwrap();
    assert_eq!(short_rx, vec![spi_response(0x40), spi_response(0), spi_response(0)]);
    assert_eq!(writes_at(&mock.ops(), spi::DLEN), vec![3]);
    assert_eq!(writes_at(&mock.ops(), spi::FIFO), vec![0x40, 0, 0]);

    mock.clear_log();
    let tx = [0x01, 0x02, 0x03];
    let mut one_rx = [0u8; 1];
    device.transfer(0, &tx, &mut one_rx, SpiMode::MODE0).unwrap();
    assert_eq!(one_rx, [spi_response(0x01)]);
    assert_eq!(writes_at(&mock.ops(), spi::FIFO), vec![1, 2, 3]);
    assert_eq!(reads_at(&mock.ops(), spi::FIFO).len(), 3);

    mock.clear_log();
    mock.set_force_status(Some(0));
    let mut rx = [0u8; 1];
    assert_eq!(
        device.transfer(0, &[0x55], &mut rx, SpiMode::MODE0).unwrap_err(),
        "bcm2711 spi: transfer timeout"
    );
    let ops = mock.ops();
    assert_eq!(reads_at(&ops, spi::CS).len(), 5);
    assert_eq!(writes_at(&ops, spi::CS), vec![spi::CS_CLEAR, spi::CS_TA, 0]);
}

// ---------------------------------------------------------------------------
// DMA mock
// ---------------------------------------------------------------------------

struct DmaMock {
    ops: RefCell<Vec<Op>>,
    status: RefCell<BTreeMap<usize, u32>>,
    pending_reset: RefCell<BTreeMap<usize, usize>>,
    reset_delay: Cell<usize>,
}

impl DmaMock {
    fn new() -> Self {
        Self {
            ops: RefCell::new(Vec::new()),
            status: RefCell::new(BTreeMap::new()),
            pending_reset: RefCell::new(BTreeMap::new()),
            reset_delay: Cell::new(0),
        }
    }

    fn set_reset_delay(&self, reads: usize) {
        self.reset_delay.set(reads);
    }

    fn set_status(&self, off: usize, val: u32) {
        self.status.borrow_mut().insert(off, val);
    }

    fn clear_status(&self, off: usize) {
        self.status.borrow_mut().remove(&off);
    }

    fn ops(&self) -> Vec<Op> {
        self.ops.borrow().clone()
    }

    fn clear_log(&self) {
        self.ops.borrow_mut().clear();
    }
}

impl Mmio32 for DmaMock {
    fn read32(&self, off: usize) -> u32 {
        let forced = self.status.borrow().get(&off).copied();
        let val = if let Some(v) = forced {
            v
        } else {
            let rem = self.pending_reset.borrow().get(&off).copied();
            match rem {
                Some(0) => {
                    self.pending_reset.borrow_mut().remove(&off);
                    0
                }
                Some(n) => {
                    self.pending_reset.borrow_mut().insert(off, n - 1);
                    dma::CS_RESET
                }
                None => 0,
            }
        };
        self.ops.borrow_mut().push(Op::Read(off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.ops.borrow_mut().push(Op::Write(off, val));
        if val & dma::CS_RESET != 0 {
            self.pending_reset.borrow_mut().insert(off, self.reset_delay.get());
        }
    }
}

// ---------------------------------------------------------------------------
// DMA tests
// ---------------------------------------------------------------------------

#[test]
fn dma_legacy_control_block_layout() {
    let offsets = [
        legacy::CS,
        legacy::CB,
        legacy::DEBUG,
        legacy::TI,
        legacy::SRC,
        legacy::DST,
        legacy::LEN,
        legacy::STRIDE,
        legacy::NEXTCONBK,
        legacy::CONBK,
    ];
    assert_eq!(offsets, [0x00, 0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C, 0x20, 0x24]);

    let ti_bits = [
        legacy::TI_INTEN,
        legacy::TI_TDMODE,
        legacy::TI_WAIT_RESP,
        legacy::TI_DEST_INC,
        legacy::TI_DEST_WIDTH,
        legacy::TI_DEST_DREQ,
        legacy::TI_DEST_IGNORE,
        legacy::TI_SRC_INC,
        legacy::TI_SRC_WIDTH,
        legacy::TI_SRC_DREQ,
        legacy::TI_SRC_IGNORE,
        legacy::TI_BURST_LENGTH_SHIFT,
        legacy::TI_PERMAP_SHIFT,
        legacy::TI_WAITS_SHIFT,
        legacy::TI_NO_WIDE_BURSTS,
    ];
    assert_eq!(ti_bits, [1, 2, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 12, 16, 21, 1 << 26]);
    assert_eq!(legacy::TI_BURST_LENGTH_MASK, 0xF << 12);
    assert_eq!(legacy::TI_PERMAP_MASK, 0x1F << 16);
    assert_eq!(legacy::TI_WAITS_MASK, 0xF << 21);
    assert_eq!(legacy::TXFR_LEN_MASK, 0x3FFF_FFFF);
    assert_eq!(legacy::ControlBlock::WORDS, 8);
    assert_eq!(legacy::ControlBlock::SIZE, 32);

    let ti = legacy::TI_INTEN
        | legacy::TI_DEST_INC
        | legacy::TI_SRC_INC
        | (3 << legacy::TI_BURST_LENGTH_SHIFT)
        | (5 << legacy::TI_PERMAP_SHIFT)
        | legacy::TI_NO_WIDE_BURSTS;
    let cb =
        legacy::ControlBlock::new(ti, 0x2000_0000, 0xFE20_4000, 0x10, 0x0000_0100, 0x3000_0000);
    let words = cb.to_words();
    assert_eq!(words, [ti, 0x2000_0000, 0xFE20_4000, 0x10, 0x0000_0100, 0x3000_0000, 0, 0]);
    let bytes = cb.to_bytes();
    assert_eq!(bytes.len(), 32);
    for (i, word) in words.iter().enumerate() {
        assert_eq!(&bytes[i * 4..i * 4 + 4], &word.to_le_bytes());
    }
    assert_eq!(&bytes[24..32], &[0u8; 8]);
    assert_eq!(legacy::ControlBlock::from_words(words), cb);
    assert_eq!(legacy::ControlBlock::from_bytes(&bytes).unwrap(), cb);
    assert!(legacy::ControlBlock::from_bytes(&bytes[..31]).is_err());
}

#[test]
fn dma4_control_block_layout() {
    let offsets = [
        dma4::CS,
        dma4::CB,
        dma4::CB_HI,
        dma4::DEBUG,
        dma4::TI,
        dma4::SRC,
        dma4::SRC_HI,
        dma4::DST,
        dma4::DST_HI,
        dma4::LEN,
        dma4::NEXT_CB,
        dma4::DEBUG2,
    ];
    assert_eq!(offsets, [0x00, 0x04, 0x08, 0x0C, 0x10, 0x14, 0x18, 0x1C, 0x20, 0x24, 0x28, 0x2C]);
    assert_eq!(dma4::SRC_INFO, dma4::SRC_HI);
    assert_eq!(dma4::DST_INFO, dma4::DST_HI);
    assert_eq!(dma4::ControlBlock::WORDS, 8);
    assert_eq!(dma4::ControlBlock::SIZE, 32);

    let src = 0x12_3456_789A_u64;
    let dst = 0xAB_CDEF_0123_u64;
    let ti = 0x0001_0001;
    let len = 0x1234;
    let next_cb = 0x0000_4000;
    let cb = dma4::ControlBlock::new(ti, src, dst, len, next_cb).unwrap();
    assert_eq!(cb.src_addr(), src);
    assert_eq!(cb.dst_addr(), dst);
    let words = cb.to_words();
    assert_eq!(words, [ti, 0x3456_789A, 0x12, 0xCDEF_0123, 0xAB, len, next_cb, 0,]);
    let bytes = cb.to_bytes();
    assert_eq!(bytes.len(), 32);
    for (i, word) in words.iter().enumerate() {
        assert_eq!(&bytes[i * 4..i * 4 + 4], &word.to_le_bytes());
    }
    assert_eq!(dma4::ControlBlock::from_words(words), cb);
    assert_eq!(dma4::ControlBlock::from_bytes(&bytes).unwrap(), cb);

    let mut reserved = cb;
    reserved.reserved = 0xDEAD_BEEF;
    assert_eq!(reserved.to_words()[7], 0xDEAD_BEEF);
    assert_eq!(dma4::ControlBlock::from_bytes(&reserved.to_bytes()).unwrap(), reserved);

    assert!(dma4::ControlBlock::new(ti, 1u64 << 40, 0, 4, 0).is_err());
    assert!(dma4::ControlBlock::new(ti, 0, 1u64 << 40, 4, 0).is_err());
    assert!(dma4::ControlBlock::from_bytes(&bytes[..31]).is_err());
}

#[test]
fn dma_channel_offsets_and_bases() {
    assert_eq!(dma::DMA_BASE, 0xFE00_7000);
    assert_eq!(dma::DMA4_BASE, 0xFE00_7B00);
    assert_eq!(dma::CHANNEL_STRIDE, 0x100);
    assert_eq!(dma::channel_offset(0), Ok(0));
    assert_eq!(dma::channel_offset(6), Ok(0x600));
    assert_eq!(dma::legacy_channel_base(6), Ok(0xFE00_7600));
    assert!(dma::channel_offset(7).is_err());
    assert_eq!(dma::dma4_channel_offset(3), Ok(0x300));
    assert_eq!(dma::dma4_channel_base(3), Ok(0xFE00_7E00));
    assert!(dma::dma4_channel_offset(4).is_err());
}

#[test]
fn dma_legacy_reset_start_poll_and_irq_ack() {
    let mock = DmaMock::new();
    let dma = Dma::new(&mock);
    let base = dma::legacy_channel_base(2).unwrap();

    dma.start(2, 0x0001_235F).unwrap();
    assert_eq!(
        mock.ops(),
        vec![
            Op::Write(base + legacy::CB, 0x0001_2340),
            Op::Write(base + legacy::CS, dma::CS_ACTIVE),
        ]
    );

    mock.set_status(base + legacy::CS, dma::CS_END);
    mock.clear_log();
    dma.poll_complete(2).unwrap();
    assert_eq!(reads_at(&mock.ops(), base + legacy::CS), vec![dma::CS_END]);

    mock.set_status(base + legacy::CS, dma::CS_END | dma::CS_INT);
    mock.clear_log();
    dma.poll_complete(2).unwrap();
    assert_eq!(reads_at(&mock.ops(), base + legacy::CS), vec![dma::CS_END | dma::CS_INT]);

    mock.set_status(base + legacy::CS, dma::CS_ERROR | dma::CS_END);
    mock.clear_log();
    assert_eq!(dma.poll_complete(2).unwrap_err(), "bcm2711 dma: channel error");
    assert_eq!(reads_at(&mock.ops(), base + legacy::CS).len(), 1);

    mock.set_status(base + legacy::CS, dma::CS_ACTIVE);
    mock.clear_log();
    let limited = Dma::with_poll_limit(&mock, 4);
    assert_eq!(limited.poll_complete(2).unwrap_err(), "bcm2711 dma: completion timeout");
    assert_eq!(reads_at(&mock.ops(), base + legacy::CS).len(), 4);

    mock.set_status(base + legacy::CS, 0x1234);
    assert_eq!(dma.status(2).unwrap(), 0x1234);

    mock.clear_log();
    dma.irq_ack(2).unwrap();
    assert_eq!(mock.ops(), vec![Op::Write(base + legacy::CS, dma::CS_INT)]);

    mock.clear_log();
    mock.clear_status(base + legacy::CS);
    mock.set_reset_delay(2);
    dma.reset(2).unwrap();
    let ops = mock.ops();
    assert_eq!(writes_at(&ops, base + legacy::CS), vec![dma::CS_RESET]);
    assert_eq!(reads_at(&ops, base + legacy::CS), vec![dma::CS_RESET, dma::CS_RESET, 0]);

    mock.set_status(base + legacy::CS, dma::CS_RESET);
    mock.clear_log();
    let limited = Dma::with_poll_limit(&mock, 3);
    assert_eq!(limited.reset(2).unwrap_err(), "bcm2711 dma: channel reset timeout");
    assert_eq!(reads_at(&mock.ops(), base + legacy::CS).len(), 3);

    mock.clear_log();
    assert!(dma.start(7, 0).is_err());
    assert!(dma.reset(7).is_err());
    assert!(dma.poll_complete(7).is_err());
    assert!(dma.irq_ack(7).is_err());
    assert!(dma.status(7).is_err());
    assert!(mock.ops().is_empty());
}

#[test]
fn dma4_reset_start_poll_and_irq_ack() {
    let mock = DmaMock::new();
    let dma = Dma4::new(&mock);
    let base = dma::dma4_channel_base(2).unwrap();

    dma.start(2, 0x0000_0002_0001_235F).unwrap();
    assert_eq!(
        mock.ops(),
        vec![
            Op::Write(base + dma4::CB, 0x0001_2340),
            Op::Write(base + dma4::CB_HI, 2),
            Op::Write(base + dma4::CS, dma::CS_ACTIVE),
        ]
    );

    mock.clear_log();
    assert!(dma.start(2, 1u64 << 40).is_err());
    assert!(dma.start(4, 0).is_err());
    assert!(mock.ops().is_empty());

    mock.set_status(base + dma4::CS, dma::CS_INT);
    mock.clear_log();
    dma.poll_complete(2).unwrap();
    assert_eq!(reads_at(&mock.ops(), base + dma4::CS), vec![dma::CS_INT]);

    mock.set_status(base + dma4::CS, dma::CS_ERROR | dma::CS_INT);
    mock.clear_log();
    assert_eq!(dma.poll_complete(2).unwrap_err(), "bcm2711 dma4: channel error");

    mock.set_status(base + dma4::CS, dma::CS_ACTIVE);
    mock.clear_log();
    let limited = Dma4::with_poll_limit(&mock, 4);
    assert_eq!(limited.poll_complete(2).unwrap_err(), "bcm2711 dma4: completion timeout");
    assert_eq!(reads_at(&mock.ops(), base + dma4::CS).len(), 4);

    mock.set_status(base + dma4::CS, 0x4321);
    assert_eq!(dma.status(2).unwrap(), 0x4321);

    mock.clear_log();
    dma.irq_ack(2).unwrap();
    assert_eq!(mock.ops(), vec![Op::Write(base + dma4::CS, dma::CS_INT)]);

    mock.clear_log();
    mock.set_reset_delay(1);
    mock.clear_status(base + dma4::CS);
    dma.reset(2).unwrap();
    let ops = mock.ops();
    assert_eq!(writes_at(&ops, base + dma4::CS), vec![dma::CS_RESET]);
    assert_eq!(reads_at(&ops, base + dma4::CS), vec![dma::CS_RESET, 0]);

    mock.set_status(base + dma4::CS, dma::CS_RESET);
    mock.clear_log();
    let limited = Dma4::with_poll_limit(&mock, 2);
    assert_eq!(limited.reset(2).unwrap_err(), "bcm2711 dma4: channel reset timeout");
    assert_eq!(reads_at(&mock.ops(), base + dma4::CS).len(), 2);

    mock.clear_log();
    assert!(dma.poll_complete(4).is_err());
    assert!(dma.irq_ack(4).is_err());
    assert!(dma.status(4).is_err());
    assert!(mock.ops().is_empty());
}
