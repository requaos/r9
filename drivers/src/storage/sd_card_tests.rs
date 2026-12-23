use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

use port::Result;

use super::sd_card::{CardDelay, SdCardConfig, decode_csd_sectors, init_sd_card};
use super::sdhci::{
    CLOCK_INT_ENABLE, CLOCK_INT_STABLE, COMMAND_DATA_PRESENT, Command, DmaDirection,
    HOST_CONTROL1_4BIT, NORMAL_INT_BUF_READ_READY, NORMAL_INT_CMD_COMPLETE, NORMAL_INT_ERROR,
    NORMAL_INT_XFER_COMPLETE, OCR_HCS, PRESENT_BUF_READ_ENABLE, REG_ARGUMENT, REG_BUFFER_DATA_PORT,
    REG_CLOCK_CONTROL, REG_COMMAND, REG_ERROR_INT_STAT, REG_HOST_CONTROL1, REG_NORMAL_INT_STAT,
    REG_PRESENT_STATE, REG_RESPONSE0, REG_RESPONSE1, REG_RESPONSE2, REG_RESPONSE3, REG_SW_RESET,
    REG_TRANSFER_MODE, ResponseType, Sdhci, SdhciDma, SdhciRegs, TRANSFER_MODE_READ,
};

struct MockCard {
    regs: RefCell<[u8; 0x100]>,
    present: Cell<u32>,
    pio_read: RefCell<VecDeque<u8>>,
    commands: RefCell<Vec<(u8, u32)>>,
    acmd41_calls: Cell<usize>,
    ready_after: Cell<usize>,
    high_capacity: Cell<bool>,
    fail_cmd6: Cell<bool>,
    fail_reads: Cell<bool>,
    mbr: RefCell<[u8; 512]>,
    c_size: Cell<u32>,
    csd_version: Cell<u32>,
}

impl MockCard {
    fn new() -> Self {
        Self {
            regs: RefCell::new([0; 0x100]),
            present: Cell::new(0),
            pio_read: RefCell::new(VecDeque::new()),
            commands: RefCell::new(Vec::new()),
            acmd41_calls: Cell::new(0),
            ready_after: Cell::new(2),
            high_capacity: Cell::new(true),
            fail_cmd6: Cell::new(false),
            fail_reads: Cell::new(false),
            mbr: RefCell::new([0u8; 512]),
            c_size: Cell::new(0x1000),
            csd_version: Cell::new(1),
        }
    }

    fn get16(&self, off: usize) -> u16 {
        let r = self.regs.borrow();
        u16::from_le_bytes([r[off], r[off + 1]])
    }

    fn set16(&self, off: usize, val: u16) {
        let mut r = self.regs.borrow_mut();
        r[off..off + 2].copy_from_slice(&val.to_le_bytes());
    }

    fn get32(&self, off: usize) -> u32 {
        let r = self.regs.borrow();
        u32::from_le_bytes([r[off], r[off + 1], r[off + 2], r[off + 3]])
    }

    fn set32(&self, off: usize, val: u32) {
        let mut r = self.regs.borrow_mut();
        r[off..off + 4].copy_from_slice(&val.to_le_bytes());
    }

    fn raise(&self, bits: u16) {
        let value = self.get16(REG_NORMAL_INT_STAT) | bits;
        self.set16(REG_NORMAL_INT_STAT, value);
    }

    fn fail(&self, bits: u16) {
        let value = self.get16(REG_ERROR_INT_STAT) | bits;
        self.set16(REG_ERROR_INT_STAT, value);
        self.raise(NORMAL_INT_ERROR);
    }

    fn set_response(&self, words: [u32; 4]) {
        self.set32(REG_RESPONSE0, words[0]);
        self.set32(REG_RESPONSE1, words[1]);
        self.set32(REG_RESPONSE2, words[2]);
        self.set32(REG_RESPONSE3, words[3]);
    }

    fn handle_command(&self, command: u16) {
        let index = ((command >> 8) & 0x3F) as u8;
        let arg = self.get32(REG_ARGUMENT);
        self.commands.borrow_mut().push((index, arg));
        match index {
            0 | 7 | 16 | 55 | 12 | 6 => {
                if index == 6 && self.fail_cmd6.get() {
                    self.fail(1 << 3);
                    return;
                }
                self.set_response([0, 0, 0, 0]);
            }
            2 => self.set_response([0x1234_5678, 0x9ABC_DEF0, 0x0FED_CBA9, 0x8765_4321]),
            3 => self.set_response([u32::from(0xBEEFu16) << 16, 0, 0, 0]),
            8 => self.set_response([0x1AA | ((arg & 0xF) << 8), 0, 0, 0]),
            9 => {
                let mut csd = [0u32; 4];
                csd[1] = self.c_size.get() << 8;
                csd[3] = self.csd_version.get() << 22;
                self.set_response(csd);
            }
            41 => {
                let calls = self.acmd41_calls.get() + 1;
                self.acmd41_calls.set(calls);
                let mut ocr = 0x00FF_8000u32;
                if calls >= self.ready_after.get() {
                    ocr |= 1 << 31;
                    if self.high_capacity.get() {
                        ocr |= OCR_HCS;
                    }
                }
                self.set_response([ocr, 0, 0, 0]);
            }
            18 | 17 => {
                if self.fail_reads.get() {
                    self.fail(1 << 4);
                    return;
                }
                if self.get16(REG_TRANSFER_MODE) & TRANSFER_MODE_READ == 0 {
                    self.fail(1 << 4);
                    return;
                }
                let mut queue = self.pio_read.borrow_mut();
                queue.clear();
                queue.extend(self.mbr.borrow().iter().copied());
                self.present.set(PRESENT_BUF_READ_ENABLE);
                self.raise(
                    NORMAL_INT_CMD_COMPLETE | NORMAL_INT_BUF_READ_READY | NORMAL_INT_XFER_COMPLETE,
                );
                return;
            }
            _ => self.set_response([0, 0, 0, 0]),
        }
        if command & COMMAND_DATA_PRESENT != 0 {
            self.raise(NORMAL_INT_XFER_COMPLETE);
        }
        self.raise(NORMAL_INT_CMD_COMPLETE);
    }
}

impl SdhciRegs for MockCard {
    fn read8(&self, off: usize) -> u8 {
        self.regs.borrow()[off]
    }

    fn write8(&self, off: usize, val: u8) {
        if off == REG_SW_RESET {
            return;
        }
        self.regs.borrow_mut()[off] = val;
    }

    fn read16(&self, off: usize) -> u16 {
        self.get16(off)
    }

    fn write16(&self, off: usize, val: u16) {
        match off {
            REG_NORMAL_INT_STAT | REG_ERROR_INT_STAT => {
                let current = self.get16(off);
                self.set16(off, current & !val);
            }
            REG_CLOCK_CONTROL => {
                let stored = if val & CLOCK_INT_ENABLE != 0 { val | CLOCK_INT_STABLE } else { val };
                self.set16(off, stored);
            }
            REG_COMMAND => {
                self.set16(off, val);
                self.handle_command(val);
            }
            _ => self.set16(off, val),
        }
    }

    fn read32(&self, off: usize) -> u32 {
        match off {
            REG_PRESENT_STATE => self.present.get(),
            REG_BUFFER_DATA_PORT => {
                let mut bytes = [0u8; 4];
                let mut queue = self.pio_read.borrow_mut();
                for byte in &mut bytes {
                    *byte = queue.pop_front().unwrap_or(0);
                }
                if !queue.is_empty() {
                    self.raise(NORMAL_INT_BUF_READ_READY);
                }
                u32::from_le_bytes(bytes)
            }
            _ => self.get32(off),
        }
    }

    fn write32(&self, off: usize, val: u32) {
        if off == REG_PRESENT_STATE {
            self.present.set(val);
        } else {
            self.set32(off, val);
        }
    }
}

struct MockDma;

impl SdhciDma for MockDma {
    fn prepare_dma(&self, _buf: &[u8], _dir: DmaDirection) -> Result<u64> {
        Err("mock dma not used")
    }
    fn sync_for_device(&self, _buf: &mut [u8], _dma_addr: u64, _dir: DmaDirection) {}
    fn sync_for_cpu(&self, _buf: &mut [u8], _dma_addr: u64, _dir: DmaDirection) {}
}

struct MockDelay {
    calls: Cell<u32>,
    total_us: Cell<u64>,
}

impl MockDelay {
    fn new() -> Self {
        Self { calls: Cell::new(0), total_us: Cell::new(0) }
    }
}

impl CardDelay for MockDelay {
    fn delay_us(&self, us: u32) {
        self.calls.set(self.calls.get() + 1);
        self.total_us.set(self.total_us.get() + u64::from(us));
    }
}

fn cfg(max_polls: usize) -> SdCardConfig {
    SdCardConfig {
        init_divider: 0x200,
        run_divider: 4,
        max_acmd41_polls: max_polls,
        acmd41_delay_us: 10_000,
    }
}

#[test]
fn csd_v2_sector_decode() {
    let csd = super::sdhci::Response::from_words([0, 0, 0, 1 << 22]);
    assert_eq!(decode_csd_sectors(&csd).unwrap(), 1024);
    let csd = super::sdhci::Response::from_words([0, 0x3F_FFFF << 8, 0, 1 << 22]);
    assert_eq!(decode_csd_sectors(&csd).unwrap(), (0x40_0000u64) * 1024);
    let v1 = super::sdhci::Response::from_words([0, 0, 0, 0]);
    assert_eq!(decode_csd_sectors(&v1), Err("sd: unsupported CSD version"));
}

#[test]
fn init_identifies_card_reads_csd_and_mbr() {
    let card = MockCard::new();
    card.mbr.borrow_mut()[510] = 0x55;
    card.mbr.borrow_mut()[511] = 0xAA;
    card.mbr.borrow_mut()[0] = 0x42;
    card.c_size.set(0x2000);
    let delay = MockDelay::new();
    let host = Sdhci::new(&card);
    let info = init_sd_card(&host, cfg(8), &delay).expect("card init");
    assert_eq!(info.rca, 0xBEEF);
    assert!(info.high_capacity);
    assert_eq!(info.sectors, (0x2000u64 + 1) * 1024);
    assert_eq!(info.bus_width, 4);
    assert_eq!(info.mbr[0], 0x42);
    assert_eq!(info.mbr[510], 0x55);
    assert_eq!(info.mbr[511], 0xAA);
    assert_eq!(delay.calls.get(), 1);
    assert_eq!(delay.total_us.get(), 10_000);
    let commands = card.commands.borrow().clone();
    let indexes: Vec<u8> = commands.iter().map(|(i, _)| *i).collect();
    assert_eq!(&indexes[..5], &[0, 8, 55, 41, 55]);
    assert!(indexes.contains(&2));
    assert!(indexes.contains(&3));
    assert!(indexes.contains(&9));
    assert!(indexes.contains(&7));
    assert!(indexes.contains(&16));
    assert!(indexes.contains(&6));
    assert!(indexes.contains(&18));
    assert_eq!(card.read8(REG_HOST_CONTROL1) & HOST_CONTROL1_4BIT, HOST_CONTROL1_4BIT);
    assert_eq!(card.acmd41_calls.get(), 2);
}

#[test]
fn missing_card_times_out_and_does_not_issue_reads() {
    let card = MockCard::new();
    card.ready_after.set(1_000_000);
    let delay = MockDelay::new();
    let host = Sdhci::new(&card);
    assert_eq!(init_sd_card(&host, cfg(3), &delay), Err("sd: card not ready"));
    assert_eq!(delay.calls.get(), 3);
    assert_eq!(card.acmd41_calls.get(), 3);
    assert!(!card.commands.borrow().iter().any(|(i, _)| *i == 18));
}

#[test]
fn cmd6_failure_falls_back_to_one_bit_bus() {
    let card = MockCard::new();
    card.fail_cmd6.set(true);
    let delay = MockDelay::new();
    let host = Sdhci::new(&card);
    let info = init_sd_card(&host, cfg(4), &delay).expect("fallback init");
    assert_eq!(info.bus_width, 1);
    assert_eq!(card.read8(REG_HOST_CONTROL1) & HOST_CONTROL1_4BIT, 0);
    assert!(card.commands.borrow().iter().any(|(i, _)| *i == 18));
}

#[test]
fn read_failure_is_reported() {
    let card = MockCard::new();
    card.fail_reads.set(true);
    let delay = MockDelay::new();
    let host = Sdhci::new(&card);
    assert!(init_sd_card(&host, cfg(4), &delay).is_err());
}

#[test]
fn response_type_helpers_smoke() {
    assert_eq!(ResponseType::R2.bits(), 1);
    assert_eq!(Command::new(9, 0, ResponseType::R2).response, ResponseType::R2);
    let dma = MockDma;
    assert!(dma.prepare_dma(&[], DmaDirection::FromCard).is_err());
}
