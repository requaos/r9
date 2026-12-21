//! Mock SdhciRegs/SdhciDma tests for the shared SDHCI/SDIO core.

use core::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;

use port::Result;
use crate::sdhci::{
    BusVoltage, BusWidth, CAP0_8BIT_SUPPORT, CAP0_64BIT_SUPPORT, CAP0_ADMA2_SUPPORT,
    CAP0_BASE_CLK_SHIFT, CAP0_HIGH_SPEED_SUPPORT, CAP0_SDMA_SUPPORT, CAP0_VDD_1V8_SUPPORT,
    CAP0_VDD_3V3_SUPPORT, CAP1_CLOCK_MULTIPLIER_SHIFT, CAP1_DRIVER_TYPE_A,
    CAP1_RETUNING_COUNT_SHIFT, CAP1_RETUNING_MODE_SHIFT, CAP1_SDR50_SUPPORT, CAP1_SDR104_SUPPORT,
    CAP1_USE_SDR50_TUNING, CLOCK_DIVIDER_MASK, CLOCK_INT_ENABLE, CLOCK_INT_STABLE,
    CLOCK_SD_CLOCK_ENABLE, COMMAND_DATA_PRESENT, Command, DmaDirection, ERROR_INT_CMD_CRC,
    ERROR_INT_DATA_CRC, ERROR_INT_DATA_TIMEOUT, HOST_CONTROL1_4BIT, HOST_CONTROL1_8BIT,
    HOST_CONTROL1_LED, HOST_CONTROL2_1V8, HOST_CONTROL2_PRESET_ENABLE, HOST_CONTROL2_UHS_MODE_MASK,
    NORMAL_INT_BUF_READ_READY, NORMAL_INT_BUF_WRITE_READY, NORMAL_INT_CARD_INT,
    NORMAL_INT_CMD_COMPLETE, NORMAL_INT_ERROR, NORMAL_INT_XFER_COMPLETE,
    OCR_S18R, OCR_VOLTAGE_27_36, POWER_ON, POWER_VOLTAGE_3V3, PRESENT_BUF_READ_ENABLE,
    PRESENT_BUF_WRITE_ENABLE, PRESENT_CMD_INHIBIT, PRESENT_DAT_INHIBIT, REG_ARGUMENT,
    REG_BLOCK_COUNT, REG_BLOCK_SIZE, REG_BUFFER_DATA_PORT, REG_CAPABILITIES0, REG_CAPABILITIES1,
    REG_CLOCK_CONTROL, REG_COMMAND, REG_ERROR_INT_STAT, REG_HOST_CONTROL1, REG_HOST_CONTROL2,
    REG_NORMAL_INT_SIGNAL_ENABLE, REG_NORMAL_INT_STAT, REG_NORMAL_INT_STAT_ENABLE,
    REG_POWER_CONTROL, REG_PRESENT_STATE, REG_RESPONSE0, REG_RESPONSE1, REG_RESPONSE2,
    REG_RESPONSE3, REG_SDMA_ADDR, REG_SW_RESET, REG_TRANSFER_MODE, ResponseType,
    SDIO_CMD53_BLOCK_MODE, SDIO_CMD53_INCREMENT, SDIO_R5_ERROR, SDIO_R5_FUNCTION_NUMBER,
    SDIO_R5_OUT_OF_RANGE, SDIO_RW_WRITE, SW_RESET_ALL, SW_RESET_CMD, SW_RESET_DAT, Sdhci,
    SdhciCaps, SdhciDma, SdhciRegs, SdioRwExtended, TRANSFER_MODE_BLOCK_COUNT_ENABLE,
    TRANSFER_MODE_DMA, TRANSFER_MODE_MULTI, TRANSFER_MODE_READ, UhsMode, clock_divider_bits,
};

type Trace = Rc<RefCell<Vec<Event>>>;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    Read8(usize),
    Write8(usize, u8),
    Read16(usize),
    Write16(usize, u16),
    Read32(usize),
    Write32(usize, u32),
    DmaPrepare { len: usize, dir: DmaDirection, addr: u64 },
    DmaSyncForDevice { dma_addr: u64, len: usize, dir: DmaDirection },
    DmaSyncForCpu { dma_addr: u64, len: usize, dir: DmaDirection },
}

fn expected_width(off: usize) -> u8 {
    match off {
        0x28 | 0x29 | 0x2A | 0x2B | 0x2E | 0x2F => 8,
        0x04 | 0x06 | 0x0C | 0x0E | 0x2C | 0x30 | 0x32 | 0x34 | 0x36 | 0x38 | 0x3A | 0x3E => 16,
        0x00 | 0x08 | 0x10 | 0x14 | 0x18 | 0x1C | 0x20 | 0x24 | 0x40 | 0x44 => 32,
        _ => panic!("unknown register offset {off:#x}"),
    }
}

fn assert_width(off: usize, width: u8) {
    let expected = expected_width(off);
    assert_eq!(
        expected, width,
        "register {off:#04x} requires {expected}-bit access, got {width}-bit"
    );
}

struct MockSdhci {
    regs: RefCell<[u8; 0x100]>,
    present: RefCell<u32>,
    pio_read: RefCell<VecDeque<u8>>,
    pio_written: RefCell<Vec<u8>>,
    trace: Trace,
    auto_reset: Cell<bool>,
    auto_clock_stable: Cell<bool>,
    auto_complete: Cell<bool>,
    auto_buffer_ready: Cell<bool>,
    fail_command_error: Cell<u16>,
}

impl MockSdhci {
    fn new() -> Self {
        Self {
            regs: RefCell::new([0; 0x100]),
            present: RefCell::new(0),
            pio_read: RefCell::new(VecDeque::new()),
            pio_written: RefCell::new(Vec::new()),
            trace: Rc::new(RefCell::new(Vec::new())),
            auto_reset: Cell::new(true),
            auto_clock_stable: Cell::new(true),
            auto_complete: Cell::new(true),
            auto_buffer_ready: Cell::new(true),
            fail_command_error: Cell::new(0),
        }
    }

    fn trace(&self) -> Trace {
        self.trace.clone()
    }

    fn raw_get16(&self, off: usize) -> u16 {
        let regs = self.regs.borrow();
        u16::from_le_bytes([regs[off], regs[off + 1]])
    }

    fn raw_set16(&self, off: usize, val: u16) {
        let mut regs = self.regs.borrow_mut();
        let bytes = val.to_le_bytes();
        regs[off] = bytes[0];
        regs[off + 1] = bytes[1];
    }

    fn raw_get32(&self, off: usize) -> u32 {
        let regs = self.regs.borrow();
        u32::from_le_bytes([regs[off], regs[off + 1], regs[off + 2], regs[off + 3]])
    }

    fn raw_set32(&self, off: usize, val: u32) {
        let mut regs = self.regs.borrow_mut();
        regs[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn raw_or16(&self, off: usize, bits: u16) {
        let value = self.raw_get16(off) | bits;
        self.raw_set16(off, value);
    }

    fn set_reg8(&self, off: usize, val: u8) {
        assert_width(off, 8);
        self.regs.borrow_mut()[off] = val;
    }

    fn set_reg16(&self, off: usize, val: u16) {
        assert_width(off, 16);
        self.raw_set16(off, val);
    }

    fn set_reg32(&self, off: usize, val: u32) {
        assert_width(off, 32);
        if off == REG_PRESENT_STATE {
            *self.present.borrow_mut() = val;
        } else {
            self.raw_set32(off, val);
        }
    }

    fn get_reg8(&self, off: usize) -> u8 {
        assert_width(off, 8);
        self.regs.borrow()[off]
    }

    fn get_reg16(&self, off: usize) -> u16 {
        assert_width(off, 16);
        self.raw_get16(off)
    }

    fn get_reg32(&self, off: usize) -> u32 {
        assert_width(off, 32);
        if off == REG_PRESENT_STATE { *self.present.borrow() } else { self.raw_get32(off) }
    }

    fn set_present(&self, bits: u32) {
        *self.present.borrow_mut() = bits;
    }

    fn set_auto_reset(&self, enabled: bool) {
        self.auto_reset.set(enabled);
    }

    fn set_auto_clock_stable(&self, enabled: bool) {
        self.auto_clock_stable.set(enabled);
    }

    fn set_auto_complete(&self, enabled: bool) {
        self.auto_complete.set(enabled);
    }

    fn set_auto_buffer_ready(&self, enabled: bool) {
        self.auto_buffer_ready.set(enabled);
    }

    fn fail_next_command_with(&self, bits: u16) {
        self.fail_command_error.set(bits);
    }

    fn raise_normal(&self, bits: u16) {
        self.raw_or16(REG_NORMAL_INT_STAT, bits);
    }

    fn raise_error(&self, bits: u16) {
        self.raw_or16(REG_ERROR_INT_STAT, bits);
        self.raise_normal(NORMAL_INT_ERROR);
    }

    fn push_pio_read(&self, data: &[u8]) {
        self.pio_read.borrow_mut().extend(data.iter().copied());
    }

    fn remaining_pio_read(&self) -> usize {
        self.pio_read.borrow().len()
    }

    fn pio_written(&self) -> Vec<u8> {
        self.pio_written.borrow().clone()
    }

    fn on_command_write(&self, value: u16) {
        let err = self.fail_command_error.replace(0);
        if err != 0 {
            self.raise_error(err);
            return;
        }
        if !self.auto_complete.get() {
            return;
        }
        self.raise_normal(NORMAL_INT_CMD_COMPLETE);
        if value & COMMAND_DATA_PRESENT != 0 {
            self.raise_normal(NORMAL_INT_XFER_COMPLETE);
            if self.auto_buffer_ready.get() {
                let mode = self.raw_get16(REG_TRANSFER_MODE);
                let (bit, nint) = if mode & TRANSFER_MODE_READ != 0 {
                    (PRESENT_BUF_READ_ENABLE, NORMAL_INT_BUF_READ_READY)
                } else {
                    (PRESENT_BUF_WRITE_ENABLE, NORMAL_INT_BUF_WRITE_READY)
                };
                *self.present.borrow_mut() |= bit;
                self.raise_normal(nint);
            }
        }
    }
}

impl SdhciRegs for MockSdhci {
    fn read8(&self, off: usize) -> u8 {
        assert_width(off, 8);
        self.trace.borrow_mut().push(Event::Read8(off));
        self.regs.borrow()[off]
    }

    fn write8(&self, off: usize, val: u8) {
        assert_width(off, 8);
        self.trace.borrow_mut().push(Event::Write8(off, val));
        if off == REG_SW_RESET {
            if !self.auto_reset.get() {
                self.regs.borrow_mut()[off] = val;
            }
            return;
        }
        self.regs.borrow_mut()[off] = val;
    }

    fn read16(&self, off: usize) -> u16 {
        assert_width(off, 16);
        self.trace.borrow_mut().push(Event::Read16(off));
        self.raw_get16(off)
    }

    fn write16(&self, off: usize, val: u16) {
        assert_width(off, 16);
        self.trace.borrow_mut().push(Event::Write16(off, val));
        match off {
            REG_NORMAL_INT_STAT | REG_ERROR_INT_STAT => {
                let current = self.raw_get16(off);
                self.raw_set16(off, current & !val);
            }
            REG_CLOCK_CONTROL => {
                let stored = if val & CLOCK_INT_ENABLE != 0 && self.auto_clock_stable.get() {
                    val | CLOCK_INT_STABLE
                } else {
                    val
                };
                self.raw_set16(off, stored);
            }
            REG_COMMAND => {
                self.raw_set16(off, val);
                self.on_command_write(val);
            }
            _ => self.raw_set16(off, val),
        }
    }

    fn read32(&self, off: usize) -> u32 {
        assert_width(off, 32);
        self.trace.borrow_mut().push(Event::Read32(off));
        match off {
            REG_PRESENT_STATE => *self.present.borrow(),
            REG_BUFFER_DATA_PORT => {
                let mut bytes = [0u8; 4];
                let more = {
                    let mut queue = self.pio_read.borrow_mut();
                    for byte in &mut bytes {
                        *byte = queue.pop_front().unwrap_or(0);
                    }
                    !queue.is_empty()
                };
                if more && self.auto_buffer_ready.get() {
                    self.raise_normal(NORMAL_INT_BUF_READ_READY);
                }
                u32::from_le_bytes(bytes)
            }
            _ => self.raw_get32(off),
        }
    }

    fn write32(&self, off: usize, val: u32) {
        assert_width(off, 32);
        self.trace.borrow_mut().push(Event::Write32(off, val));
        match off {
            REG_PRESENT_STATE => *self.present.borrow_mut() = val,
            REG_BUFFER_DATA_PORT => {
                self.pio_written.borrow_mut().extend_from_slice(&val.to_le_bytes());
                if self.auto_buffer_ready.get() {
                    self.raise_normal(NORMAL_INT_BUF_WRITE_READY);
                }
            }
            _ => self.raw_set32(off, val),
        }
    }
}

struct MockDma {
    trace: Trace,
    dma_addr: Cell<u64>,
    fail_prepare: Cell<bool>,
    read: RefCell<VecDeque<u8>>,
    written: RefCell<Vec<u8>>,
}

impl MockDma {
    fn new(trace: Trace) -> Self {
        Self {
            trace,
            dma_addr: Cell::new(0x4000_0000),
            fail_prepare: Cell::new(false),
            read: RefCell::new(VecDeque::new()),
            written: RefCell::new(Vec::new()),
        }
    }

    fn set_dma_addr(&self, addr: u64) {
        self.dma_addr.set(addr);
    }

    fn set_fail_prepare(&self, fail: bool) {
        self.fail_prepare.set(fail);
    }

    fn push_read(&self, data: &[u8]) {
        self.read.borrow_mut().extend(data.iter().copied());
    }

    fn remaining_read(&self) -> usize {
        self.read.borrow().len()
    }

    fn written(&self) -> Vec<u8> {
        self.written.borrow().clone()
    }
}

impl SdhciDma for MockDma {
    fn prepare_dma(&self, buf: &[u8], dir: DmaDirection) -> Result<u64> {
        let addr = self.dma_addr.get();
        self.trace.borrow_mut().push(Event::DmaPrepare { len: buf.len(), dir, addr });
        if self.fail_prepare.get() {
            return Err("mock dma prepare failed");
        }
        Ok(addr)
    }

    fn sync_for_device(&self, buf: &mut [u8], dma_addr: u64, dir: DmaDirection) {
        self.trace.borrow_mut().push(Event::DmaSyncForDevice { dma_addr, len: buf.len(), dir });
        if dir == DmaDirection::ToCard {
            self.written.borrow_mut().extend_from_slice(buf);
        }
    }

    fn sync_for_cpu(&self, buf: &mut [u8], dma_addr: u64, dir: DmaDirection) {
        self.trace.borrow_mut().push(Event::DmaSyncForCpu { dma_addr, len: buf.len(), dir });
        if dir == DmaDirection::FromCard {
            let mut queue = self.read.borrow_mut();
            for byte in buf.iter_mut() {
                *byte = queue.pop_front().unwrap_or(0);
            }
        }
    }
}

fn clear(trace: &Trace) {
    trace.borrow_mut().clear();
}

fn find(trace: &Trace, event: &Event) -> usize {
    let events = trace.borrow();
    events.iter().position(|e| e == event).unwrap_or_else(|| panic!("missing {event:?}"))
}

fn writes8(trace: &Trace, off: usize) -> Vec<u8> {
    trace
        .borrow()
        .iter()
        .filter_map(|event| match event {
            Event::Write8(reg, val) if *reg == off => Some(*val),
            _ => None,
        })
        .collect()
}

fn writes16(trace: &Trace, off: usize) -> Vec<u16> {
    trace
        .borrow()
        .iter()
        .filter_map(|event| match event {
            Event::Write16(reg, val) if *reg == off => Some(*val),
            _ => None,
        })
        .collect()
}

fn writes32(trace: &Trace, off: usize) -> Vec<u32> {
    trace
        .borrow()
        .iter()
        .filter_map(|event| match event {
            Event::Write32(reg, val) if *reg == off => Some(*val),
            _ => None,
        })
        .collect()
}

fn commands(trace: &Trace) -> Vec<(u32, u16)> {
    let mut out = Vec::new();
    let mut argument = None;
    for event in trace.borrow().iter() {
        match event {
            Event::Write32(REG_ARGUMENT, value) => argument = Some(*value),
            Event::Write16(REG_COMMAND, word) => {
                out.push((argument.take().unwrap_or(0), *word));
            }
            _ => {}
        }
    }
    out
}

#[test]
fn mock_rejects_32bit_on_16bit_registers() {
    let regs = MockSdhci::new();
    let two_byte_only = [0x3E, 0x04, 0x06, 0x0C, 0x0E, 0x2C, 0x30, 0x32];
    for off in two_byte_only {
        let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| regs.read32(off)));
        assert!(read.is_err(), "read32({off:#x}) must panic");
        let write = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| regs.write32(off, 0)));
        assert!(write.is_err(), "write32({off:#x}) must panic");
        let value = regs.read16(off);
        regs.write16(off, value);
    }
    assert_eq!(regs.read16(REG_HOST_CONTROL2), 0);
}

#[test]
fn reset_sequences_and_timeout() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    ctl.reset_all().unwrap();
    assert_eq!(writes8(&trace, REG_SW_RESET), vec![SW_RESET_ALL]);
    clear(&trace);
    ctl.reset_cmd().unwrap();
    assert_eq!(writes8(&trace, REG_SW_RESET), vec![SW_RESET_CMD]);
    clear(&trace);
    ctl.reset_dat().unwrap();
    assert_eq!(writes8(&trace, REG_SW_RESET), vec![SW_RESET_DAT]);

    let stuck = MockSdhci::new();
    stuck.set_auto_reset(false);
    let stuck_trace = stuck.trace();
    let mut ctl2 = Sdhci::new(&stuck);
    ctl2.set_poll_limit(3);
    assert_eq!(ctl2.poll_limit(), 3);
    assert_eq!(ctl2.reset_all(), Err("sdhci reset timeout"));
    let reads =
        stuck_trace.borrow().iter().filter(|e| matches!(e, Event::Read8(REG_SW_RESET))).count();
    assert_eq!(reads, 3);
}

#[test]
fn capabilities_parse_cap0_cap1() {
    let regs = MockSdhci::new();
    let cap0 = 50
        | (1 << 7)
        | (200 << CAP0_BASE_CLK_SHIFT)
        | (2 << 16)
        | CAP0_8BIT_SUPPORT
        | CAP0_ADMA2_SUPPORT
        | CAP0_HIGH_SPEED_SUPPORT
        | CAP0_SDMA_SUPPORT
        | CAP0_VDD_3V3_SUPPORT
        | CAP0_VDD_1V8_SUPPORT
        | CAP0_64BIT_SUPPORT;
    let cap1 = CAP1_SDR50_SUPPORT
        | CAP1_SDR104_SUPPORT
        | CAP1_DRIVER_TYPE_A
        | (5 << CAP1_RETUNING_COUNT_SHIFT)
        | CAP1_USE_SDR50_TUNING
        | (2 << CAP1_RETUNING_MODE_SHIFT)
        | (4 << CAP1_CLOCK_MULTIPLIER_SHIFT);
    regs.set_reg32(REG_CAPABILITIES0, cap0);
    regs.set_reg32(REG_CAPABILITIES1, cap1);
    let ctl = Sdhci::new(&regs);
    let caps = ctl.capabilities();
    assert_eq!(caps.timeout_clock_hz, 50_000_000);
    assert_eq!(caps.base_clock_hz, 200_000_000);
    assert_eq!(caps.max_block_len, 2048);
    assert!(caps.supports_8bit);
    assert!(caps.supports_adma2);
    assert!(!caps.supports_adma1);
    assert!(caps.supports_high_speed);
    assert!(caps.supports_sdma);
    assert!(caps.supports_3v3);
    assert!(!caps.supports_3v0);
    assert!(caps.supports_1v8);
    assert!(caps.supports_64bit);
    assert!(caps.supports_sdr50);
    assert!(caps.supports_sdr104);
    assert!(!caps.supports_ddr50);
    assert!(caps.supports_driver_type_a);
    assert!(!caps.supports_driver_type_c);
    assert!(!caps.supports_driver_type_d);
    assert_eq!(caps.retuning_count, 5);
    assert!(caps.use_sdr50_tuning);
    assert_eq!(caps.retuning_mode, 2);
    assert_eq!(caps.clock_multiplier, 4);
    assert_eq!(regs.get_reg32(REG_CAPABILITIES0), cap0);

    let defaults = SdhciCaps::from_raw(0, 0);
    assert_eq!(defaults.max_block_len, 512);
    assert_eq!(defaults.base_clock_hz, 0);
    assert_eq!(defaults.timeout_clock_hz, 0);
    assert!(!defaults.supports_sdma);
}

#[test]
fn clock_divider_and_internal_clock_stable() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    ctl.set_clock_divider(0x2AB).unwrap();
    let clk_writes = writes16(&trace, REG_CLOCK_CONTROL);
    assert_eq!(clk_writes.len(), 3);
    assert_eq!(clk_writes[0] & CLOCK_SD_CLOCK_ENABLE, 0);
    let bits = clock_divider_bits(0x2AB);
    assert_eq!(bits, (0xAB << 8) | (0x2 << 6));
    assert_eq!(clk_writes[1] & CLOCK_DIVIDER_MASK, bits);
    assert_eq!(clk_writes[1] & CLOCK_INT_ENABLE, CLOCK_INT_ENABLE);
    assert_eq!(clk_writes[1] & CLOCK_INT_STABLE, 0);
    assert_eq!(clk_writes[1] & CLOCK_SD_CLOCK_ENABLE, 0);
    assert_eq!(clk_writes[2] & CLOCK_DIVIDER_MASK, bits);
    assert_eq!(clk_writes[2] & CLOCK_INT_ENABLE, CLOCK_INT_ENABLE);
    assert_eq!(clk_writes[2] & CLOCK_SD_CLOCK_ENABLE, CLOCK_SD_CLOCK_ENABLE);
    let clk = regs.get_reg16(REG_CLOCK_CONTROL);
    assert_eq!(clk & CLOCK_DIVIDER_MASK, bits);
    assert_eq!(clk & CLOCK_SD_CLOCK_ENABLE, CLOCK_SD_CLOCK_ENABLE);
    assert_eq!(clk & CLOCK_INT_STABLE, CLOCK_INT_STABLE);
    assert_eq!(ctl.set_clock_divider(0x400), Err("sdhci invalid clock divider"));

    let stuck = MockSdhci::new();
    stuck.set_auto_clock_stable(false);
    let stuck_trace = stuck.trace();
    let mut ctl2 = Sdhci::new(&stuck);
    ctl2.set_poll_limit(3);
    assert_eq!(ctl2.set_clock_divider(4), Err("sdhci clock timeout"));
    assert_eq!(writes16(&stuck_trace, REG_CLOCK_CONTROL).len(), 2);
    assert_eq!(
        stuck_trace
            .borrow()
            .iter()
            .filter(|e| matches!(e, Event::Read16(REG_CLOCK_CONTROL)))
            .count(),
        4
    );
}

#[test]
fn power_and_bus_width_setup() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    ctl.set_bus_power(BusVoltage::V3_3).unwrap();
    assert_eq!(regs.get_reg8(REG_POWER_CONTROL), POWER_ON | POWER_VOLTAGE_3V3);
    assert_eq!(regs.get_reg8(REG_POWER_CONTROL), 0x0F);
    ctl.set_bus_power(BusVoltage::V1_8).unwrap();
    assert_eq!(regs.get_reg8(REG_POWER_CONTROL), 0x0B);
    ctl.set_bus_power(BusVoltage::V3_0).unwrap();
    assert_eq!(regs.get_reg8(REG_POWER_CONTROL), 0x0D);
    ctl.power_off().unwrap();
    assert_eq!(regs.get_reg8(REG_POWER_CONTROL), 0);
    assert_eq!(writes8(&trace, REG_POWER_CONTROL), vec![0x0F, 0x0B, 0x0D, 0]);

    regs.set_reg8(REG_HOST_CONTROL1, HOST_CONTROL1_LED);
    ctl.set_bus_width(BusWidth::Bits4).unwrap();
    let width = regs.get_reg8(REG_HOST_CONTROL1);
    assert_eq!(width & HOST_CONTROL1_LED, HOST_CONTROL1_LED);
    assert_eq!(width & HOST_CONTROL1_4BIT, HOST_CONTROL1_4BIT);
    assert_eq!(width & HOST_CONTROL1_8BIT, 0);
    ctl.set_bus_width(BusWidth::Bits8).unwrap();
    let width = regs.get_reg8(REG_HOST_CONTROL1);
    assert_eq!(width & HOST_CONTROL1_LED, HOST_CONTROL1_LED);
    assert_eq!(width & HOST_CONTROL1_4BIT, 0);
    assert_eq!(width & HOST_CONTROL1_8BIT, HOST_CONTROL1_8BIT);
    ctl.set_bus_width(BusWidth::Bits1).unwrap();
    let width = regs.get_reg8(REG_HOST_CONTROL1);
    assert_eq!(width & HOST_CONTROL1_LED, HOST_CONTROL1_LED);
    assert_eq!(width & (HOST_CONTROL1_4BIT | HOST_CONTROL1_8BIT), 0);
}

#[test]
fn host_control2_1v8_and_hs400_mode() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    regs.set_reg16(REG_HOST_CONTROL2, HOST_CONTROL2_PRESET_ENABLE);
    ctl.set_1v8_signaling(true).unwrap();
    assert_eq!(regs.get_reg16(REG_HOST_CONTROL2), HOST_CONTROL2_PRESET_ENABLE | HOST_CONTROL2_1V8);
    ctl.set_uhs_mode(UhsMode::Sdr104).unwrap();
    assert_eq!(regs.get_reg16(REG_HOST_CONTROL2) & HOST_CONTROL2_UHS_MODE_MASK, 3);
    ctl.enable_hs400().unwrap();
    let host2 = regs.get_reg16(REG_HOST_CONTROL2);
    assert_eq!(host2 & HOST_CONTROL2_UHS_MODE_MASK, 5);
    assert_eq!(host2 & HOST_CONTROL2_1V8, HOST_CONTROL2_1V8);
    assert_eq!(host2 & HOST_CONTROL2_PRESET_ENABLE, HOST_CONTROL2_PRESET_ENABLE);
    assert_eq!(regs.get_reg8(REG_HOST_CONTROL1) & HOST_CONTROL1_8BIT, HOST_CONTROL1_8BIT);
    ctl.set_1v8_signaling(false).unwrap();
    let host2 = regs.get_reg16(REG_HOST_CONTROL2);
    assert_eq!(host2 & HOST_CONTROL2_1V8, 0);
    assert_eq!(host2 & HOST_CONTROL2_UHS_MODE_MASK, 5);
    assert_eq!(host2 & HOST_CONTROL2_PRESET_ENABLE, HOST_CONTROL2_PRESET_ENABLE);
    assert!(trace.borrow().contains(&Event::Read16(REG_HOST_CONTROL2)));
    assert!(trace.borrow().iter().any(|e| matches!(e, Event::Write16(REG_HOST_CONTROL2, _))));
}

#[test]
fn command_engine_response_and_inhibit_timeout() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let mut ctl = Sdhci::new(&regs);
    regs.set_reg32(REG_RESPONSE0, 0x1234_5678);
    let cmd = Command::new(13, 0xDEAD_BEEF, ResponseType::R1);
    assert_eq!(cmd.command_word(), 0x0D1A);
    let resp = ctl.send_command(cmd).unwrap();
    assert_eq!(resp.word0(), 0x1234_5678);
    assert_eq!(commands(&trace), vec![(0xDEAD_BEEF, 0x0D1A)]);
    assert!(trace.borrow().contains(&Event::Write16(REG_NORMAL_INT_STAT, NORMAL_INT_CMD_COMPLETE)));

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0xA0);
    regs.set_reg32(REG_RESPONSE1, 0xB1);
    regs.set_reg32(REG_RESPONSE2, 0xC2);
    regs.set_reg32(REG_RESPONSE3, 0xD3);
    let r2 = Command::new(2, 0, ResponseType::R2);
    assert_eq!(r2.command_word(), 0x0209);
    let resp = ctl.send_command(r2).unwrap();
    assert_eq!(resp.raw(), [0xA0, 0xB1, 0xC2, 0xD3]);
    assert_eq!(resp.word(3), 0xD3);
    assert!(trace.borrow().contains(&Event::Read32(REG_RESPONSE3)));

    assert_eq!(
        ctl.send_command(Command::new(17, 0, ResponseType::R1).with_data(true)),
        Err("sdhci data command requires data transfer")
    );

    regs.set_present(PRESENT_CMD_INHIBIT);
    ctl.set_poll_limit(2);
    clear(&trace);
    assert_eq!(
        ctl.send_command(Command::new(13, 0, ResponseType::R1)),
        Err("sdhci inhibit timeout")
    );
    assert!(!trace.borrow().iter().any(|e| matches!(e, Event::Write16(REG_COMMAND, _))));
    assert_eq!(
        trace.borrow().iter().filter(|e| matches!(e, Event::Read32(REG_PRESENT_STATE))).count(),
        2
    );

    regs.set_present(PRESENT_DAT_INHIBIT);
    clear(&trace);
    let mut buf = [0u8; 16];
    assert_eq!(ctl.read_block(0, &mut buf), Err("sdhci inhibit timeout"));
    assert!(!trace.borrow().iter().any(|e| matches!(e, Event::Write16(REG_COMMAND, _))));
}

#[test]
fn storage_initialization_commands() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    regs.set_reg32(REG_RESPONSE0, 0x1234_5678);
    ctl.go_idle_state().unwrap();
    ctl.send_if_cond(1, 0xAA).unwrap();
    ctl.send_op_cond(OCR_VOLTAGE_27_36 | (1 << 30)).unwrap();
    ctl.sd_send_op_cond(0xBEEF, OCR_VOLTAGE_27_36 | (1 << 30)).unwrap();
    ctl.all_send_cid().unwrap();
    assert_eq!(ctl.send_relative_addr().unwrap(), 0x1234);
    ctl.select_card(0x1234).unwrap();
    ctl.set_block_len(512).unwrap();
    assert_eq!(ctl.set_block_len(0), Err("sdhci invalid block length"));
    assert_eq!(
        commands(&trace),
        vec![
            (0, 0x0000),
            (0x1AA, 0x081A),
            (OCR_VOLTAGE_27_36 | (1 << 30), 0x0102),
            (u32::from(0xBEEFu16) << 16, 0x371A),
            (OCR_VOLTAGE_27_36 | (1 << 30), 0x2902),
            (0, 0x0209),
            (0, 0x031A),
            (u32::from(0x1234u16) << 16, 0x071B),
            (512, 0x101A),
        ]
    );
}

#[test]
fn single_block_read_pio() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    let expected: Vec<u8> = (0..512).map(|i| (i * 7 + 3) as u8).collect();
    regs.push_pio_read(&expected);
    let mut buf = vec![0u8; 512];
    ctl.read_block(0x1234, &mut buf).unwrap();
    assert_eq!(buf, expected);
    assert_eq!(regs.remaining_pio_read(), 0);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![512]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![1]);
    assert_eq!(writes16(&trace, REG_TRANSFER_MODE), vec![TRANSFER_MODE_READ]);
    assert_eq!(commands(&trace), vec![(0x1234, 0x113A)]);
    assert!(writes32(&trace, REG_SDMA_ADDR).is_empty());
    assert!(
        trace
            .borrow()
            .iter()
            .any(|e| matches!(e, Event::Write16(REG_NORMAL_INT_STAT, NORMAL_INT_XFER_COMPLETE)))
    );
    assert_eq!(
        trace.borrow().iter().filter(|e| matches!(e, Event::Read32(REG_BUFFER_DATA_PORT))).count(),
        128
    );
    assert_eq!(regs.pio_written().len(), 0);
}

#[test]
fn single_block_write_pio() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    let expected: Vec<u8> = (0..512).map(|i| (i * 11 + 1) as u8).collect();
    let mut buf = expected.clone();
    ctl.write_block(0x55AA, &mut buf).unwrap();
    assert_eq!(regs.pio_written(), expected);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![512]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![1]);
    assert_eq!(writes16(&trace, REG_TRANSFER_MODE), vec![0]);
    assert_eq!(commands(&trace), vec![(0x55AA, 0x183A)]);
    assert!(writes32(&trace, REG_SDMA_ADDR).is_empty());
    assert_eq!(
        trace
            .borrow()
            .iter()
            .filter(|e| matches!(e, Event::Write32(REG_BUFFER_DATA_PORT, _)))
            .count(),
        128
    );
    let mut bad = Vec::new();
    assert_eq!(ctl.read_block(0, &mut bad), Err("sdhci invalid block size"));
}

#[test]
fn multi_block_read_pio_with_cmd12() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    let expected: Vec<u8> = (0..1024).map(|i| (i * 5 + 9) as u8).collect();
    regs.push_pio_read(&expected);
    let mut buf = vec![0u8; 1024];
    ctl.read_blocks(0x2000, 512, &mut buf).unwrap();
    assert_eq!(buf, expected);
    assert_eq!(regs.remaining_pio_read(), 0);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![512]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![2]);
    assert_eq!(
        writes16(&trace, REG_TRANSFER_MODE),
        vec![TRANSFER_MODE_READ | TRANSFER_MODE_MULTI | TRANSFER_MODE_BLOCK_COUNT_ENABLE]
    );
    assert_eq!(commands(&trace), vec![(0x2000, 0x123A), (0, 0x0C1B)]);
    let xfer_ack = find(&trace, &Event::Write16(REG_NORMAL_INT_STAT, NORMAL_INT_XFER_COMPLETE));
    let stop = find(&trace, &Event::Write16(REG_COMMAND, 0x0C1B));
    assert!(xfer_ack < stop);
    let mut short = vec![0u8; 100];
    assert_eq!(ctl.read_blocks(0, 512, &mut short), Err("sdhci block length mismatch"));
}

#[test]
fn sdma_read_sync_order_and_data() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let dma = MockDma::new(trace.clone());
    let ctl = Sdhci::with_dma(&regs, &dma);
    let expected: Vec<u8> = (0..512).map(|i| (i * 3) as u8).collect();
    dma.push_read(&expected);
    let mut buf = vec![0u8; 512];
    ctl.read_block(0x100, &mut buf).unwrap();
    assert_eq!(buf, expected);
    assert_eq!(dma.remaining_read(), 0);
    assert_eq!(writes32(&trace, REG_SDMA_ADDR), vec![0x4000_0000]);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![512]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![1]);
    assert_eq!(writes16(&trace, REG_TRANSFER_MODE), vec![TRANSFER_MODE_DMA | TRANSFER_MODE_READ]);
    assert_eq!(commands(&trace), vec![(0x100, 0x113A)]);
    assert!(!trace.borrow().iter().any(|e| matches!(
        e,
        Event::Read32(REG_BUFFER_DATA_PORT) | Event::Write32(REG_BUFFER_DATA_PORT, _)
    )));
    let prepare = find(
        &trace,
        &Event::DmaPrepare { len: 512, dir: DmaDirection::FromCard, addr: 0x4000_0000 },
    );
    let sync_device = find(
        &trace,
        &Event::DmaSyncForDevice { dma_addr: 0x4000_0000, len: 512, dir: DmaDirection::FromCard },
    );
    let sdma_write = find(&trace, &Event::Write32(REG_SDMA_ADDR, 0x4000_0000));
    let command_write = find(&trace, &Event::Write16(REG_COMMAND, 0x113A));
    let sync_cpu = find(
        &trace,
        &Event::DmaSyncForCpu { dma_addr: 0x4000_0000, len: 512, dir: DmaDirection::FromCard },
    );
    assert!(prepare < sync_device);
    assert!(sync_device < sdma_write);
    assert!(sdma_write < command_write);
    assert!(command_write < sync_cpu);
}

#[test]
fn sdma_multi_block_write_and_stop() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let dma = MockDma::new(trace.clone());
    let ctl = Sdhci::with_dma(&regs, &dma);
    let mut data: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
    let expected = data.clone();
    ctl.write_blocks(0x300, 512, &mut data).unwrap();
    assert_eq!(dma.written(), expected);
    assert_eq!(writes32(&trace, REG_SDMA_ADDR), vec![0x4000_0000]);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![512]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![2]);
    assert_eq!(
        writes16(&trace, REG_TRANSFER_MODE),
        vec![TRANSFER_MODE_DMA | TRANSFER_MODE_MULTI | TRANSFER_MODE_BLOCK_COUNT_ENABLE]
    );
    assert_eq!(commands(&trace), vec![(0x300, 0x193A), (0, 0x0C1B)]);
    assert!(!trace.borrow().iter().any(|e| matches!(
        e,
        Event::Read32(REG_BUFFER_DATA_PORT) | Event::Write32(REG_BUFFER_DATA_PORT, _)
    )));
    let prepare = find(
        &trace,
        &Event::DmaPrepare { len: 1024, dir: DmaDirection::ToCard, addr: 0x4000_0000 },
    );
    let sync_device = find(
        &trace,
        &Event::DmaSyncForDevice { dma_addr: 0x4000_0000, len: 1024, dir: DmaDirection::ToCard },
    );
    let sdma_write = find(&trace, &Event::Write32(REG_SDMA_ADDR, 0x4000_0000));
    let command_write = find(&trace, &Event::Write16(REG_COMMAND, 0x193A));
    let sync_cpu = find(
        &trace,
        &Event::DmaSyncForCpu { dma_addr: 0x4000_0000, len: 1024, dir: DmaDirection::ToCard },
    );
    let stop_write = find(&trace, &Event::Write16(REG_COMMAND, 0x0C1B));
    assert!(prepare < sync_device);
    assert!(sync_device < sdma_write);
    assert!(sdma_write < command_write);
    assert!(command_write < sync_cpu);
    assert!(sync_cpu < stop_write);
}

#[test]
fn dma_address_above_32bit_rejected() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let dma = MockDma::new(trace.clone());
    let ctl = Sdhci::with_dma(&regs, &dma);
    let mut buf = vec![0u8; 512];
    dma.set_dma_addr(0x1_0000_0000);
    assert_eq!(ctl.read_block(0, &mut buf), Err("sdhci dma address exceeds 32-bit"));
    assert!(writes32(&trace, REG_SDMA_ADDR).is_empty());
    assert!(commands(&trace).is_empty());
    assert!(
        !trace
            .borrow()
            .iter()
            .any(|e| matches!(e, Event::DmaSyncForDevice { .. } | Event::DmaSyncForCpu { .. }))
    );

    clear(&trace);
    dma.set_dma_addr(0xFFFF_FF00);
    assert_eq!(ctl.read_block(0, &mut buf), Err("sdhci dma address exceeds 32-bit"));
    assert!(writes32(&trace, REG_SDMA_ADDR).is_empty());
    assert!(commands(&trace).is_empty());

    clear(&trace);
    dma.set_dma_addr(0x4000_0000);
    dma.set_fail_prepare(true);
    assert_eq!(ctl.read_block(0, &mut buf), Err("mock dma prepare failed"));
    assert!(commands(&trace).is_empty());
    assert!(writes32(&trace, REG_SDMA_ADDR).is_empty());

    clear(&trace);
    dma.set_fail_prepare(false);
    dma.set_dma_addr(0xFFFF_FE00);
    let mut edge = vec![0u8; 512];
    ctl.read_block(0, &mut edge).unwrap();
    assert_eq!(writes32(&trace, REG_SDMA_ADDR), vec![0xFFFF_FE00]);
}

#[test]
fn sdio_cmd5_cmd52_argument_packing_and_flags() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    regs.set_reg32(REG_RESPONSE0, 0x90FF_8000);
    assert_eq!(ctl.sdio_send_op_cond(false).unwrap(), 0x90FF_8000);
    regs.set_reg32(REG_RESPONSE0, 0x90FF_8000);
    assert_eq!(ctl.sdio_send_op_cond(true).unwrap(), 0x90FF_8000);
    let cmds = commands(&trace);
    assert_eq!(cmds[0], (OCR_VOLTAGE_27_36, 0x0502));
    assert_eq!(cmds[1], (OCR_VOLTAGE_27_36 | OCR_S18R, 0x0502));
    assert_eq!(cmds[1].0, 0x01FF_8000);

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0x0000_00A5);
    assert_eq!(ctl.sdio_read_byte(1, 0x10020).unwrap(), 0xA5);
    let read_arg = (1u32 << 28) | (0x10020u32 << 9);
    assert_eq!(commands(&trace), vec![(read_arg, 0x341A)]);

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0x0000_005A);
    assert_eq!(ctl.sdio_write_byte(2, 0x1ABCD, 0x5A).unwrap(), 0x5A);
    let write_arg = SDIO_RW_WRITE | (2u32 << 28) | (0x1ABCDu32 << 9) | 0x5A;
    assert_eq!(commands(&trace), vec![(write_arg, 0x341A)]);

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0x0000_0042);
    assert_eq!(ctl.sdio_read_byte(0, 0x10).unwrap(), 0x42);
    assert_eq!(commands(&trace), vec![(0x10u32 << 9, 0x341A)]);

    regs.set_reg32(REG_RESPONSE0, SDIO_R5_OUT_OF_RANGE);
    assert_eq!(ctl.sdio_read_byte(1, 0), Err("sdio out of range"));
    regs.set_reg32(REG_RESPONSE0, SDIO_R5_FUNCTION_NUMBER);
    assert_eq!(ctl.sdio_read_byte(1, 0), Err("sdio invalid function"));
    regs.set_reg32(REG_RESPONSE0, SDIO_R5_ERROR);
    assert_eq!(ctl.sdio_read_byte(1, 0), Err("sdio command error"));
    assert_eq!(ctl.sdio_read_byte(8, 0), Err("sdio invalid function"));
    assert_eq!(ctl.sdio_read_byte(0, 0x20000), Err("sdio invalid address"));
}

#[test]
fn sdio_cmd53_byte_mode_pio_read_write() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    regs.set_reg32(REG_RESPONSE0, 0);
    let expected = [0x11u8, 0x22, 0x33, 0x44, 0x55];
    regs.push_pio_read(&expected);
    let mut buf = [0u8; 5];
    let req = SdioRwExtended {
        write: false,
        func: 1,
        addr: 0x1000,
        block_mode: false,
        increment: false,
        block_len: 0,
    };
    ctl.sdio_rw_extended(req, &mut buf).unwrap();
    assert_eq!(buf, expected);
    assert_eq!(regs.remaining_pio_read(), 0);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![5]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![1]);
    assert_eq!(writes16(&trace, REG_TRANSFER_MODE), vec![TRANSFER_MODE_READ]);
    let read_arg = (1u32 << 28) | (0x1000u32 << 9) | 5;
    assert_eq!(commands(&trace), vec![(read_arg, 0x353A)]);
    assert_eq!(
        trace.borrow().iter().filter(|e| matches!(e, Event::Read32(REG_BUFFER_DATA_PORT))).count(),
        2
    );

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0);
    let source = [1u8, 2, 3, 4, 5, 6, 7];
    let mut wbuf = source.to_vec();
    let req = SdioRwExtended {
        write: true,
        func: 2,
        addr: 0x2000,
        block_mode: false,
        increment: true,
        block_len: 0,
    };
    ctl.sdio_rw_extended(req, &mut wbuf).unwrap();
    assert_eq!(&regs.pio_written()[..source.len()], &source[..]);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![7]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![1]);
    assert_eq!(writes16(&trace, REG_TRANSFER_MODE), vec![0]);
    let write_arg = SDIO_RW_WRITE | (2u32 << 28) | SDIO_CMD53_INCREMENT | (0x2000u32 << 9) | 7;
    assert_eq!(commands(&trace), vec![(write_arg, 0x353A)]);
    assert_eq!(
        trace
            .borrow()
            .iter()
            .filter(|e| matches!(e, Event::Write32(REG_BUFFER_DATA_PORT, _)))
            .count(),
        2
    );
    assert!(writes32(&trace, REG_SDMA_ADDR).is_empty());
}

#[test]
fn sdio_cmd53_block_mode_sdma() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let dma = MockDma::new(trace.clone());
    let ctl = Sdhci::with_dma(&regs, &dma);
    regs.set_reg32(REG_RESPONSE0, 0);
    let expected: Vec<u8> = (0..32).map(|i| 0x40 + i as u8).collect();
    dma.push_read(&expected);
    let mut buf = vec![0u8; 32];
    let req = SdioRwExtended {
        write: false,
        func: 1,
        addr: 0x800,
        block_mode: true,
        increment: true,
        block_len: 16,
    };
    ctl.sdio_rw_extended(req, &mut buf).unwrap();
    assert_eq!(buf, expected);
    assert_eq!(dma.remaining_read(), 0);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![16]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![2]);
    assert_eq!(
        writes16(&trace, REG_TRANSFER_MODE),
        vec![
            TRANSFER_MODE_DMA
                | TRANSFER_MODE_MULTI
                | TRANSFER_MODE_BLOCK_COUNT_ENABLE
                | TRANSFER_MODE_READ
        ]
    );
    assert_eq!(writes32(&trace, REG_SDMA_ADDR), vec![0x4000_0000]);
    let read_arg =
        (1u32 << 28) | SDIO_CMD53_BLOCK_MODE | SDIO_CMD53_INCREMENT | (0x800u32 << 9) | 2;
    assert_eq!(commands(&trace), vec![(read_arg, 0x353A)]);
    assert!(!trace.borrow().iter().any(|e| matches!(
        e,
        Event::Read32(REG_BUFFER_DATA_PORT) | Event::Write32(REG_BUFFER_DATA_PORT, _)
    )));
    let prepare = find(
        &trace,
        &Event::DmaPrepare { len: 32, dir: DmaDirection::FromCard, addr: 0x4000_0000 },
    );
    let sync_device = find(
        &trace,
        &Event::DmaSyncForDevice { dma_addr: 0x4000_0000, len: 32, dir: DmaDirection::FromCard },
    );
    let sdma_write = find(&trace, &Event::Write32(REG_SDMA_ADDR, 0x4000_0000));
    let command_write = find(&trace, &Event::Write16(REG_COMMAND, 0x353A));
    let sync_cpu = find(
        &trace,
        &Event::DmaSyncForCpu { dma_addr: 0x4000_0000, len: 32, dir: DmaDirection::FromCard },
    );
    assert!(prepare < sync_device);
    assert!(sync_device < sdma_write);
    assert!(sdma_write < command_write);
    assert!(command_write < sync_cpu);
    assert_eq!(commands(&trace).len(), 1);

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0);
    let mut source: Vec<u8> = (0..16).map(|i| 0x77 + i as u8).collect();
    let expected_write = source.clone();
    let req = SdioRwExtended {
        write: true,
        func: 2,
        addr: 0x900,
        block_mode: true,
        increment: false,
        block_len: 8,
    };
    ctl.sdio_rw_extended(req, &mut source).unwrap();
    assert_eq!(dma.written(), expected_write);
    assert_eq!(writes16(&trace, REG_BLOCK_SIZE), vec![8]);
    assert_eq!(writes16(&trace, REG_BLOCK_COUNT), vec![2]);
    assert_eq!(
        writes16(&trace, REG_TRANSFER_MODE),
        vec![TRANSFER_MODE_DMA | TRANSFER_MODE_MULTI | TRANSFER_MODE_BLOCK_COUNT_ENABLE]
    );
    let write_arg = SDIO_RW_WRITE | (2u32 << 28) | SDIO_CMD53_BLOCK_MODE | (0x900u32 << 9) | 2;
    assert_eq!(commands(&trace), vec![(write_arg, 0x353A)]);
    assert_eq!(commands(&trace).len(), 1);
}

#[test]
fn card_interrupt_enable_and_ack() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let ctl = Sdhci::new(&regs);
    regs.set_reg16(REG_NORMAL_INT_STAT_ENABLE, NORMAL_INT_CMD_COMPLETE);
    regs.set_reg16(REG_NORMAL_INT_SIGNAL_ENABLE, NORMAL_INT_XFER_COMPLETE);
    ctl.set_card_interrupt_enable(true).unwrap();
    assert_eq!(
        regs.get_reg16(REG_NORMAL_INT_STAT_ENABLE),
        NORMAL_INT_CMD_COMPLETE | NORMAL_INT_CARD_INT
    );
    assert_eq!(
        regs.get_reg16(REG_NORMAL_INT_SIGNAL_ENABLE),
        NORMAL_INT_XFER_COMPLETE | NORMAL_INT_CARD_INT
    );
    assert!(!ctl.card_interrupt_pending());
    regs.raise_normal(NORMAL_INT_CARD_INT);
    assert!(ctl.card_interrupt_pending());
    assert!(ctl.take_card_interrupt());
    assert!(!ctl.card_interrupt_pending());
    assert!(!ctl.take_card_interrupt());
    assert!(ctl.ack_card_interrupt().is_ok());
    regs.raise_normal(NORMAL_INT_CARD_INT);
    let before = trace.borrow().len();
    ctl.ack_card_interrupt().unwrap();
    assert!(
        trace.borrow()[before..]
            .contains(&Event::Write16(REG_NORMAL_INT_STAT, NORMAL_INT_CARD_INT))
    );
    assert!(!ctl.card_interrupt_pending());
    ctl.set_card_interrupt_enable(false).unwrap();
    assert_eq!(regs.get_reg16(REG_NORMAL_INT_STAT_ENABLE), NORMAL_INT_CMD_COMPLETE);
    assert_eq!(regs.get_reg16(REG_NORMAL_INT_SIGNAL_ENABLE), NORMAL_INT_XFER_COMPLETE);
}

#[test]
fn crc_and_timeout_errors_surface_as_err() {
    let regs = MockSdhci::new();
    let trace = regs.trace();
    let mut ctl = Sdhci::new(&regs);
    ctl.set_poll_limit(3);

    regs.fail_next_command_with(ERROR_INT_CMD_CRC);
    assert_eq!(ctl.send_command(Command::new(13, 0, ResponseType::R1)), Err("sdhci crc error"));
    assert_eq!(ctl.error_int_status(), 0);
    assert_eq!(ctl.normal_int_status() & NORMAL_INT_ERROR, 0);
    assert!(trace.borrow().contains(&Event::Write16(REG_ERROR_INT_STAT, ERROR_INT_CMD_CRC)));
    assert!(trace.borrow().contains(&Event::Write16(REG_NORMAL_INT_STAT, NORMAL_INT_ERROR)));

    clear(&trace);
    regs.set_reg32(REG_RESPONSE0, 0);
    regs.fail_next_command_with(ERROR_INT_DATA_TIMEOUT);
    let mut buf = vec![0u8; 16];
    assert_eq!(ctl.read_block(0, &mut buf), Err("sdhci timeout"));
    assert_eq!(ctl.error_int_status(), 0);

    clear(&trace);
    regs.fail_next_command_with(ERROR_INT_DATA_CRC);
    assert_eq!(ctl.read_block(0, &mut buf), Err("sdhci crc error"));

    clear(&trace);
    regs.set_auto_complete(false);
    assert_eq!(ctl.send_command(Command::new(13, 0, ResponseType::R1)), Err("sdhci poll timeout"));
    let command_index = find(&trace, &Event::Write16(REG_COMMAND, 0x0D1A));
    let status_reads = trace.borrow()[command_index..]
        .iter()
        .filter(|e| matches!(e, Event::Read16(REG_NORMAL_INT_STAT)))
        .count();
    assert_eq!(status_reads, 3);

    let no_buffer = MockSdhci::new();
    no_buffer.set_auto_buffer_ready(false);
    let mut limited = Sdhci::new(&no_buffer);
    limited.set_poll_limit(3);
    let mut bytes = [0u8; 16];
    assert_eq!(limited.read_block(0, &mut bytes), Err("sdhci buffer timeout"));
}
