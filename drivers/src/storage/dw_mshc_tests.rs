//! Mock register/DMA tests for the DW-MSHC SD/SDIO driver.

use core::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use crate::dw_mshc::{
    BLKSIZ, BMOD, BMOD_DE, BMOD_FB, BMOD_SWR, BYTCNT, BusConfig, BusWidth, CLKDIV, CLKENA,
    CLKENA_CCLK_ENABLE, CMD, CMD_DATA_EXP, CMD_DATA_WRITE, CMD_RESP_CRC, CMD_RESP_EXP,
    CMD_RESP_LONG, CMD_START_CMD, CMD_UPDATE_CLK, CMD_USE_HOLD_REG, CMD_WAIT_PRVDATA, CMDARG, CTRL,
    CTRL_CONTROLLER_RESET, CTRL_DMA_RESET, CTRL_FIFO_RESET, CTRL_INT_ENABLE, CTRL_USE_IDMAC, CTYPE,
    CTYPE_1BIT, CTYPE_4BIT, CTYPE_8BIT, DBADDR, DES0_CHAIN, DES0_DIC, DES0_FIRST, DES0_LAST,
    DES0_OWN, DataDir, DmaSegment, DwMshc, DwMshcDma, DwMshcRegs, FIFO_BASE, IDINTEN,
    IDINTEN_DEFAULT, IDSTS, IDSTS_CES, IDSTS_FBE, IDSTS_RI, IDSTS_TI, INTMASK, IdmacDesc, PLDMND,
    PLDMND_POLL, PWREN, PWREN_POWER_ENABLE, RESP0, RESP1, RESP2, RESP3, RINTSTS, RINTSTS_CMD_DONE,
    RINTSTS_DCRC, RINTSTS_DTO, RINTSTS_RCRC, RINTSTS_RTO, RINTSTS_RXDR, RINTSTS_SDIO_INT,
    RINTSTS_TXDR, ResponseType, STATUS, STATUS_DATA_BUSY, SdioCmd53, TMOUT, UHS_REG, UHS_VOLT_18V,
    sdio_cmd5_arg, sdio_cmd52_arg, sdio_cmd53_arg, sdio_r5_data,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    RegRead(usize),
    RegWrite(usize, u32),
    DescRead(u64),
    DescWrite(u64, IdmacDesc),
    SyncDevice(u64, usize),
    SyncCpu(u64, usize),
}

struct RegState {
    regs: Vec<u32>,
    log: Rc<RefCell<Vec<Event>>>,
    stuck_reset_bits: u32,
    clock_stuck: bool,
    cmd_timeout: bool,
    cmd_error: u32,
    idmac_on_kick: u32,
    rx_fifo: VecDeque<u32>,
    tx_expected: Option<usize>,
    tx_fifo: Vec<u32>,
    status_busy_polls: usize,
}

#[derive(Clone)]
struct MockRegs {
    state: Rc<RefCell<RegState>>,
}

impl MockRegs {
    fn new(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self {
            state: Rc::new(RefCell::new(RegState {
                regs: vec![0; 0x400 / 4],
                log: log.clone(),
                stuck_reset_bits: 0,
                clock_stuck: false,
                cmd_timeout: false,
                cmd_error: 0,
                idmac_on_kick: 0,
                rx_fifo: VecDeque::new(),
                tx_expected: None,
                tx_fifo: Vec::new(),
                status_busy_polls: 0,
            })),
        }
    }

    fn set(&self, off: usize, val: u32) {
        self.state.borrow_mut().regs[off / 4] = val;
    }

    fn get(&self, off: usize) -> u32 {
        self.state.borrow().regs[off / 4]
    }

    fn log(&self) -> Vec<Event> {
        self.state.borrow().log.borrow().clone()
    }

    fn clear_log(&self) {
        self.state.borrow().log.borrow_mut().clear();
    }

    fn last_write(&self, off: usize) -> Option<u32> {
        self.state.borrow().log.borrow().iter().rev().find_map(|e| match e {
            Event::RegWrite(r, v) if *r == off => Some(*v),
            _ => None,
        })
    }

    fn set_stuck_reset(&self, bits: u32) {
        self.state.borrow_mut().stuck_reset_bits = bits;
    }

    fn set_clock_stuck(&self, stuck: bool) {
        self.state.borrow_mut().clock_stuck = stuck;
    }

    fn set_cmd_timeout(&self, timeout: bool) {
        self.state.borrow_mut().cmd_timeout = timeout;
    }

    fn set_cmd_error(&self, bits: u32) {
        self.state.borrow_mut().cmd_error = bits;
    }

    fn set_idmac_status_on_kick(&self, bits: u32) {
        self.state.borrow_mut().idmac_on_kick = bits;
    }

    fn setup_tx(&self, words: usize) {
        let mut s = self.state.borrow_mut();
        s.tx_expected = Some(words);
        s.tx_fifo.clear();
        s.regs[RINTSTS / 4] |= RINTSTS_TXDR;
        s.regs[RINTSTS / 4] &= !RINTSTS_DTO;
    }

    fn setup_rx(&self, words: &[u32]) {
        let mut s = self.state.borrow_mut();
        s.rx_fifo = words.iter().copied().collect();
        s.regs[RINTSTS / 4] |= RINTSTS_RXDR | RINTSTS_DTO;
    }

    fn tx_fifo(&self) -> Vec<u32> {
        self.state.borrow().tx_fifo.clone()
    }

    fn set_status_busy_polls(&self, polls: usize) {
        self.state.borrow_mut().status_busy_polls = polls;
    }
}

impl DwMshcRegs for MockRegs {
    fn read32(&self, off: usize) -> u32 {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegRead(off));
        let idx = off / 4;
        let mut val = s.regs[idx];
        match off {
            CTRL => {
                let clear = val
                    & (CTRL_CONTROLLER_RESET | CTRL_FIFO_RESET | CTRL_DMA_RESET)
                    & !s.stuck_reset_bits;
                s.regs[idx] &= !clear;
            }
            CMD => {
                if !s.clock_stuck {
                    s.regs[idx] &= !(CMD_START_CMD | CMD_UPDATE_CLK);
                }
            }
            BMOD => {
                s.regs[idx] &= !BMOD_SWR;
            }
            STATUS => {
                if s.status_busy_polls > 0 && val & STATUS_DATA_BUSY != 0 {
                    s.status_busy_polls -= 1;
                    if s.status_busy_polls == 0 {
                        s.regs[idx] &= !STATUS_DATA_BUSY;
                    }
                }
            }
            FIFO_BASE => {
                if let Some(word) = s.rx_fifo.pop_front() {
                    val = word;
                    if s.rx_fifo.is_empty() {
                        s.regs[RINTSTS / 4] &= !RINTSTS_RXDR;
                    }
                } else {
                    val = 0;
                }
            }
            _ => {}
        }
        val
    }

    fn write32(&self, off: usize, val: u32) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::RegWrite(off, val));
        let idx = off / 4;
        match off {
            RINTSTS | IDSTS => {
                s.regs[idx] &= !val;
            }
            FIFO_BASE => {
                s.tx_fifo.push(val);
                let finished = if let Some(rem) = s.tx_expected.as_mut() {
                    *rem = rem.saturating_sub(1);
                    *rem == 0
                } else {
                    false
                };
                if finished {
                    s.tx_expected = None;
                    s.regs[RINTSTS / 4] |= RINTSTS_DTO;
                    s.regs[RINTSTS / 4] &= !RINTSTS_TXDR;
                }
            }
            CMD => {
                s.regs[idx] = val;
                if val & CMD_START_CMD != 0 && val & CMD_UPDATE_CLK == 0 && !s.cmd_timeout {
                    s.regs[RINTSTS / 4] |= RINTSTS_CMD_DONE | s.cmd_error;
                }
            }
            PLDMND => {
                s.regs[idx] = val;
                let on_kick = s.idmac_on_kick;
                if on_kick != 0 {
                    s.regs[IDSTS / 4] |= on_kick;
                }
            }
            _ => {
                s.regs[idx] = val;
            }
        }
    }
}

struct DmaState {
    descs: BTreeMap<u64, IdmacDesc>,
    log: Rc<RefCell<Vec<Event>>>,
}

#[derive(Clone)]
struct MockDma {
    state: Rc<RefCell<DmaState>>,
}

impl MockDma {
    fn new(log: &Rc<RefCell<Vec<Event>>>) -> Self {
        Self { state: Rc::new(RefCell::new(DmaState { descs: BTreeMap::new(), log: log.clone() })) }
    }

    fn desc(&self, phys: u64) -> Option<IdmacDesc> {
        self.state.borrow().descs.get(&phys).copied()
    }
}

impl DwMshcDma for MockDma {
    fn read_desc(&self, phys: u64) -> IdmacDesc {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::DescRead(phys));
        s.descs.get(&phys).copied().unwrap_or_default()
    }

    fn write_desc(&mut self, phys: u64, desc: IdmacDesc) {
        let mut s = self.state.borrow_mut();
        s.log.borrow_mut().push(Event::DescWrite(phys, desc));
        s.descs.insert(phys, desc);
    }

    fn sync_for_device(&self, phys: u64, len: usize) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::SyncDevice(phys, len));
    }

    fn sync_for_cpu(&self, phys: u64, len: usize) {
        let s = self.state.borrow();
        s.log.borrow_mut().push(Event::SyncCpu(phys, len));
    }
}

type TestEnv = (DwMshc<MockRegs, MockDma>, MockRegs, MockDma, Rc<RefCell<Vec<Event>>>);

fn setup(poll_limit: usize) -> TestEnv {
    let log = Rc::new(RefCell::new(Vec::new()));
    let regs = MockRegs::new(&log);
    let dma = MockDma::new(&log);
    let dw = DwMshc::with_poll_limit(regs.clone(), dma.clone(), poll_limit);
    (dw, regs, dma, log)
}

#[test]
fn reset_sequence_and_timeout() {
    let (dw, regs, _dma, _log) = setup(64);
    assert_eq!(dw.reset(), Ok(()));
    let log = regs.log();
    let bits = [CTRL_CONTROLLER_RESET, CTRL_FIFO_RESET, CTRL_DMA_RESET];
    let mut cursor = 0usize;
    for bit in bits {
        let w = log[cursor..]
            .iter()
            .position(|e| matches!(e, Event::RegWrite(CTRL, v) if v & bit != 0))
            .map(|i| i + cursor)
            .expect("missing reset write");
        let r = log[w + 1..]
            .iter()
            .position(|e| matches!(e, Event::RegRead(CTRL)))
            .map(|i| i + w + 1)
            .expect("missing reset poll");
        cursor = r + 1;
    }
    assert!(log.contains(&Event::RegWrite(RINTSTS, 0xFFFF_FFFF)));
    assert_eq!(regs.get(CTRL) & (CTRL_CONTROLLER_RESET | CTRL_FIFO_RESET | CTRL_DMA_RESET), 0);

    let (dw, regs, _dma, _log) = setup(4);
    regs.set_stuck_reset(CTRL_CONTROLLER_RESET);
    assert_eq!(dw.reset(), Err("dw_mshc: controller reset timeout"));
    assert_eq_reads(&regs, CTRL, 5);
}

fn assert_eq_reads(regs: &MockRegs, off: usize, expected: usize) {
    let reads = regs.log().iter().filter(|e| matches!(e, Event::RegRead(r) if *r == off)).count();
    assert_eq!(reads, expected);
}

#[test]
fn clock_update_handshake_and_timeout() {
    let (dw, regs, _dma, _log) = setup(8);
    assert_eq!(dw.update_clock(), Ok(()));
    let log = regs.log();
    let want = Event::RegWrite(CMD, CMD_UPDATE_CLK | CMD_WAIT_PRVDATA | CMD_START_CMD);
    let pos = log.iter().position(|e| *e == want).expect("missing update clock write");
    assert!(matches!(log.get(pos + 1), Some(Event::RegRead(CMD))));
    assert!(log.iter().any(|e| matches!(e, Event::RegRead(CMD))));

    let (dw, regs, _dma, _log) = setup(4);
    regs.set_clock_stuck(true);
    assert_eq!(dw.update_clock(), Err("dw_mshc: clock update timeout"));
    assert_eq_reads(&regs, CMD, 4);
}

#[test]
fn init_4bit_1v8_config() {
    let (dw, regs, _dma, _log) = setup(64);
    let cfg =
        BusConfig { bus_width: BusWidth::Bit4, volt_1v8: true, clk_div: 7, timeout: 0x1234_5678 };
    assert_eq!(dw.init(cfg), Ok(()));
    assert_eq!(regs.get(CTYPE), CTYPE_4BIT);
    assert_eq!(regs.get(UHS_REG) & UHS_VOLT_18V, UHS_VOLT_18V);
    assert_eq!(regs.get(PWREN) & PWREN_POWER_ENABLE, PWREN_POWER_ENABLE);
    assert_eq!(regs.get(CLKDIV), 7);
    assert_eq!(regs.get(CLKENA) & CLKENA_CCLK_ENABLE, CLKENA_CCLK_ENABLE);
    assert_eq!(regs.get(CTRL) & CTRL_INT_ENABLE, CTRL_INT_ENABLE);
    assert_eq!(regs.get(TMOUT), 0x1234_5678);

    let log = regs.log();
    let clkdiv_pos = log.iter().position(|e| matches!(e, Event::RegWrite(CLKDIV, 7))).unwrap();
    let clkena_pos = log
        .iter()
        .position(|e| matches!(e, Event::RegWrite(CLKENA, v) if v & CLKENA_CCLK_ENABLE != 0))
        .unwrap();
    let clock_updates: Vec<usize> = log
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            Event::RegWrite(CMD, v) if v & CMD_UPDATE_CLK != 0 => Some(i),
            _ => None,
        })
        .collect();
    assert!(clock_updates.iter().any(|i| clkdiv_pos < *i && *i < clkena_pos));
    assert!(clock_updates.iter().any(|i| *i > clkena_pos));

    dw.set_bus_width(BusWidth::Bit1);
    assert_eq!(regs.get(CTYPE), CTYPE_1BIT);
    dw.set_bus_width(BusWidth::Bit8);
    assert_eq!(regs.get(CTYPE), CTYPE_8BIT);
    dw.set_uhs_1v8(false);
    assert_eq!(regs.get(UHS_REG) & UHS_VOLT_18V, 0);
    dw.set_power(false);
    assert_eq!(regs.get(PWREN) & PWREN_POWER_ENABLE, 0);
    assert_eq!(dw.set_clock_enable(false), Ok(()));
    assert_eq!(regs.get(CLKENA) & CLKENA_CCLK_ENABLE, 0);
}

#[test]
fn sd_block_command_encoding_and_rintsts_ack() {
    let (dw, regs, _dma, _log) = setup(32);
    regs.set(RESP0, 0x1234_5678);
    assert_eq!(dw.sd_cmd0(), Ok(()));
    assert_eq!(regs.last_write(CMDARG), Some(0));
    let cmd0 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd0 & 0x3F, 0);
    assert_eq!(
        cmd0 & (CMD_USE_HOLD_REG | CMD_START_CMD | CMD_RESP_EXP | CMD_DATA_EXP),
        CMD_USE_HOLD_REG | CMD_START_CMD
    );
    assert_eq!(regs.get(RINTSTS), 0);

    regs.clear_log();
    assert_eq!(dw.sd_cmd3(), Ok([0x1234_5678, 0, 0, 0]));
    assert_eq!(regs.last_write(CMDARG), Some(0));
    let cmd3 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd3 & 0x3F, 3);
    assert_eq!(cmd3 & (CMD_RESP_EXP | CMD_RESP_LONG | CMD_RESP_CRC), CMD_RESP_EXP | CMD_RESP_CRC);
    assert_eq!(regs.get(RINTSTS), 0);

    regs.clear_log();
    assert_eq!(dw.sd_cmd7(0x1234), Ok([0x1234_5678, 0, 0, 0]));
    assert_eq!(regs.last_write(CMDARG), Some(0x1234 << 16));
    assert_eq!(regs.last_write(CMD).unwrap() & 0x3F, 7);

    regs.clear_log();
    dw.sd_cmd17(0x2000).unwrap();
    assert_eq!(regs.last_write(CMDARG), Some(0x2000));
    let cmd17 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd17 & 0x3F, 17);
    assert_eq!(
        cmd17 & (CMD_RESP_EXP | CMD_RESP_CRC | CMD_DATA_EXP | CMD_DATA_WRITE | CMD_WAIT_PRVDATA),
        CMD_RESP_EXP | CMD_RESP_CRC | CMD_DATA_EXP | CMD_WAIT_PRVDATA
    );
    assert_eq!(regs.get(RINTSTS), 0);

    regs.clear_log();
    dw.sd_cmd24(0x3000).unwrap();
    assert_eq!(regs.last_write(CMDARG), Some(0x3000));
    let cmd24 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd24 & 0x3F, 24);
    assert_eq!(
        cmd24 & (CMD_DATA_EXP | CMD_DATA_WRITE | CMD_WAIT_PRVDATA),
        CMD_DATA_EXP | CMD_DATA_WRITE | CMD_WAIT_PRVDATA
    );
    assert_eq!(regs.get(RINTSTS), 0);

    regs.set(RESP0, 0xA1);
    regs.set(RESP1, 0xB2);
    regs.set(RESP2, 0xC3);
    regs.set(RESP3, 0xD4);
    assert_eq!(dw.send_command(2, 0, ResponseType::Long, true, None), Ok([0xA1, 0xB2, 0xC3, 0xD4]));
}

#[test]
fn data_busy_poll_and_timeout() {
    let (dw, regs, _dma, _log) = setup(4);
    regs.set(STATUS, STATUS_DATA_BUSY);
    assert_eq!(dw.sd_cmd17(0), Err("dw_mshc: card busy timeout"));
    assert!(regs.log().iter().all(|e| !matches!(e, Event::RegWrite(CMD, _))));

    let (dw, regs, _dma, _log) = setup(16);
    regs.set(STATUS, STATUS_DATA_BUSY);
    regs.set_status_busy_polls(2);
    dw.sd_cmd17(0).unwrap();
    assert_eq!(regs.get(STATUS) & STATUS_DATA_BUSY, 0);
}

#[test]
fn pio_fifo_read_write_and_timeouts() {
    let (dw, regs, _dma, _log) = setup(32);
    regs.setup_tx(2);
    let data = [0x11, 0x22, 0x33, 0x44, 0x55];
    assert_eq!(dw.pio_write(&data), Ok(()));
    assert_eq!(regs.tx_fifo(), vec![0x4433_2211, 0x0000_0055]);
    assert_eq!(regs.get(RINTSTS), 0);

    regs.setup_rx(&[0xAABB_CCDD, 0x1122_3344]);
    let mut out = [0u8; 5];
    assert_eq!(dw.pio_read(&mut out), Ok(()));
    assert_eq!(out, [0xDD, 0xCC, 0xBB, 0xAA, 0x44]);
    assert_eq!(regs.get(RINTSTS), 0);

    let (dw, _regs, _dma, _log) = setup(4);
    let mut out = [0u8; 4];
    assert_eq!(dw.pio_read(&mut out), Err("dw_mshc: RX FIFO timeout"));
    assert_eq!(dw.pio_write(&[1, 2, 3, 4]), Err("dw_mshc: TX FIFO timeout"));
}

#[test]
fn sd_block_read_write_pio() {
    let (dw, regs, _dma, _log) = setup(32);
    let data = [1u8, 2, 3, 4, 5, 6, 7, 8];
    regs.setup_tx(2);
    assert_eq!(dw.write_block(0x400, &data), Ok(()));
    assert_eq!(regs.get(BLKSIZ), 8);
    assert_eq!(regs.get(BYTCNT), 8);
    let cmd24 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd24 & 0x3F, 24);
    assert_ne!(cmd24 & CMD_DATA_WRITE, 0);
    assert_eq!(regs.tx_fifo(), vec![0x0403_0201, 0x0807_0605]);

    regs.setup_rx(&[0x0403_0201, 0x0807_0605]);
    let mut out = [0u8; 8];
    assert_eq!(dw.read_block(0x500, &mut out), Ok(()));
    assert_eq!(out, data);
    let cmd17 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd17 & 0x3F, 17);
    assert_eq!(cmd17 & CMD_DATA_WRITE, 0);

    assert_eq!(dw.read_block(0, &mut []), Err("dw_mshc: invalid block length"));
    assert_eq!(dw.write_block(0, &[]), Err("dw_mshc: invalid block length"));
}

#[test]
fn sdio_cmd5_and_cmd52_packing() {
    assert_eq!(sdio_cmd5_arg(0x00AB_CDEF, false), 0x00AB_CDEF);
    assert_eq!(sdio_cmd5_arg(0x01AB_CDEF, true), 0x01AB_CDEF);
    assert_eq!(sdio_cmd5_arg(0x01AB_CDEF, false), 0x00AB_CDEF);

    assert_eq!(sdio_cmd52_arg(false, 0, false, 0x100, 0), 0x0002_0000);
    assert_eq!(sdio_cmd52_arg(true, 1, true, 0x1FFFF, 0xA5), 0x9BFF_FEA5);
    assert_eq!(
        sdio_cmd52_arg(true, 0x0F, false, 0x0002_0000, 0x11),
        sdio_cmd52_arg(true, 7, false, 0, 0x11)
    );
    assert_eq!(sdio_r5_data(0x0000_10A5), 0xA5);

    let (dw, regs, _dma, _log) = setup(16);
    regs.set(RESP0, 0x80FF_8000);
    let resp = dw.sdio_cmd5(0x00FF_8000, true).unwrap();
    assert_eq!(resp[0], 0x80FF_8000);
    assert_eq!(regs.last_write(CMDARG), Some(0x01FF_8000));
    let cmd5 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd5 & 0x3F, 5);
    assert_eq!(cmd5 & (CMD_RESP_EXP | CMD_RESP_LONG | CMD_RESP_CRC | CMD_DATA_EXP), CMD_RESP_EXP);

    regs.set(RESP0, 0x0000_10A5);
    let resp = dw.sdio_cmd52(true, 1, true, 0x1FFFF, 0xA5).unwrap();
    assert_eq!(resp, 0x0000_10A5);
    assert_eq!(sdio_r5_data(resp), 0xA5);
    assert_eq!(regs.last_write(CMDARG), Some(0x9BFF_FEA5));
    let cmd52 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd52 & 0x3F, 52);
    assert_eq!(cmd52 & (CMD_RESP_EXP | CMD_RESP_CRC | CMD_DATA_EXP), CMD_RESP_EXP | CMD_RESP_CRC);
}

#[test]
fn sdio_cmd53_arg_packing() {
    assert_eq!(sdio_cmd53_arg(false, 0, false, false, 0x1000, 4), 0x0020_0004);
    assert_eq!(sdio_cmd53_arg(true, 2, true, true, 0x200, 2), 0xAC04_0002);
    assert_eq!(sdio_cmd53_arg(false, 7, false, true, 0, 0x1FF), 0x7400_01FF);
    assert_eq!(sdio_cmd53_arg(false, 0xF, false, false, 0x3_FFFF, 0x1FF), 0x73FF_FFFF);

    let byte = SdioCmd53 {
        write: false,
        func: 0,
        block_mode: false,
        incr_addr: false,
        addr: 0x1000,
        count: 4,
        block_size: 0,
    };
    assert_eq!(byte.arg(), 0x0020_0004);
    assert_eq!(byte.total_bytes(), 4);

    let block = SdioCmd53 {
        write: true,
        func: 1,
        block_mode: true,
        incr_addr: true,
        addr: 0x40,
        count: 2,
        block_size: 512,
    };
    assert_eq!(block.arg(), 0x9C00_8002);
    assert_eq!(block.total_bytes(), 1024);
    assert_eq!(SdioCmd53 { count: 0, ..byte }.total_bytes(), 512);
}

#[test]
fn sdio_cmd53_pio_byte_write_and_block_read() {
    let (dw, regs, _dma, _log) = setup(64);
    regs.setup_tx(2);
    let req = SdioCmd53 {
        write: true,
        func: 1,
        block_mode: false,
        incr_addr: true,
        addr: 0x100,
        count: 5,
        block_size: 0,
    };
    let mut data = [1u8, 2, 3, 4, 5];
    assert_eq!(dw.sdio_cmd53_pio(req, &mut data), Ok(()));
    assert_eq!(regs.get(BLKSIZ), 5);
    assert_eq!(regs.get(BYTCNT), 5);
    assert_eq!(regs.last_write(CMDARG), Some(req.arg()));
    let cmd53 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd53 & 0x3F, 53);
    assert_eq!(
        cmd53 & (CMD_DATA_EXP | CMD_DATA_WRITE | CMD_WAIT_PRVDATA),
        CMD_DATA_EXP | CMD_DATA_WRITE | CMD_WAIT_PRVDATA
    );
    assert_eq!(regs.tx_fifo(), vec![0x0403_0201, 0x0000_0005]);
    assert_eq!(regs.get(RINTSTS), 0);

    let req = SdioCmd53 {
        write: false,
        func: 2,
        block_mode: true,
        incr_addr: false,
        addr: 0x200,
        count: 2,
        block_size: 4,
    };
    regs.setup_rx(&[0x0403_0201, 0x0807_0605]);
    let mut out = [0u8; 8];
    assert_eq!(dw.sdio_cmd53_pio(req, &mut out), Ok(()));
    assert_eq!(out, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(regs.get(BLKSIZ), 4);
    assert_eq!(regs.get(BYTCNT), 8);
    assert_eq!(regs.last_write(CMDARG), Some(req.arg()));
    let cmd53 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd53 & (CMD_DATA_EXP | CMD_DATA_WRITE), CMD_DATA_EXP);

    let mismatch = SdioCmd53 { count: 4, ..req };
    let mut short = [0u8; 3];
    assert_eq!(dw.sdio_cmd53_pio(mismatch, &mut short), Err("dw_mshc: transfer length mismatch"));
    let zero_block = SdioCmd53 { block_mode: true, block_size: 0, count: 1, ..req };
    assert_eq!(dw.sdio_cmd53_pio(zero_block, &mut []), Err("dw_mshc: zero block size"));
}

#[test]
fn idmac_descriptor_chain_and_sync_order() {
    let (mut dw, regs, dma, log) = setup(64);
    let ring = 0x1000_0000u64;
    let segments = [DmaSegment::new(0x2000_0000, 0x1800), DmaSegment::new(0x3000_0000, 64)];
    regs.set_idmac_status_on_kick(IDSTS_TI);
    assert_eq!(dw.idmac_transfer(ring, DataDir::Write, &segments), Ok(()));

    let desc0 = dma.desc(ring).unwrap();
    let desc1 = dma.desc(ring + 16).unwrap();
    let desc2 = dma.desc(ring + 32).unwrap();
    assert_eq!(desc0.des0, DES0_OWN | DES0_DIC | DES0_CHAIN | DES0_FIRST);
    assert_eq!(desc0.des1, 0x1000);
    assert_eq!(desc0.des2, 0x2000_0000);
    assert_eq!(desc0.des3, (ring + 16) as u32);
    assert_eq!(desc1.des0, DES0_OWN | DES0_DIC | DES0_CHAIN);
    assert_eq!(desc1.des1, 0x800);
    assert_eq!(desc1.des2, 0x2000_1000);
    assert_eq!(desc1.des3, (ring + 32) as u32);
    assert_eq!(desc2.des0, DES0_OWN | DES0_LAST);
    assert_eq!(desc2.des1, 64);
    assert_eq!(desc2.des2, 0x3000_0000);
    assert_eq!(desc2.des3, 0);
    assert!(desc0.own());
    assert!(!desc0.card_error());
    assert_eq!(desc0.buffer_len(), 0x1000);

    assert_eq!(regs.get(DBADDR), ring as u32);
    assert_ne!(regs.get(CTRL) & CTRL_USE_IDMAC, 0);
    assert_eq!(regs.get(BMOD) & (BMOD_FB | BMOD_DE), BMOD_FB | BMOD_DE);
    assert_eq!(regs.get(IDINTEN), IDINTEN_DEFAULT);
    assert_eq!(regs.get(IDSTS), 0);

    let events = log.borrow().clone();
    let kick = events.iter().position(|e| *e == Event::RegWrite(PLDMND, PLDMND_POLL)).unwrap();
    let last_sync_dev = events.iter().rposition(|e| matches!(e, Event::SyncDevice(..))).unwrap();
    let first_idsts_read = events
        .iter()
        .enumerate()
        .skip(kick)
        .find_map(|(i, e)| (*e == Event::RegRead(IDSTS)).then_some(i))
        .unwrap();
    let first_sync_cpu = events.iter().position(|e| matches!(e, Event::SyncCpu(..))).unwrap();
    assert!(last_sync_dev < kick, "sync_for_device must precede kick");
    assert!(kick < first_idsts_read);
    assert!(first_idsts_read < first_sync_cpu, "sync_for_cpu must follow completion");
    assert!(events.contains(&Event::SyncDevice(ring, 3 * 16)));
    assert!(events.contains(&Event::SyncDevice(0x2000_0000, 0x1800)));
    assert!(events.contains(&Event::SyncDevice(0x3000_0000, 64)));
    assert!(events.contains(&Event::SyncCpu(ring, 3 * 16)));
    assert!(events.contains(&Event::SyncCpu(0x2000_0000, 0x1800)));
    assert!(events.contains(&Event::SyncCpu(0x3000_0000, 64)));
}

#[test]
fn idmac_read_direction_and_errors() {
    let (mut dw, regs, dma, _log) = setup(32);
    let ring = 0x4000_0000u64;
    let segments = [DmaSegment::new(0x5000_0000, 128)];
    regs.set_idmac_status_on_kick(IDSTS_RI);
    assert_eq!(dw.idmac_transfer(ring, DataDir::Read, &segments), Ok(()));
    let desc = dma.desc(ring).unwrap();
    assert_eq!(desc.des0, DES0_OWN | DES0_FIRST | DES0_LAST);
    assert_eq!(desc.des1, 128);
    assert_eq!(desc.des3, 0);

    let (mut dw, regs, _dma, _log) = setup(16);
    regs.set_idmac_status_on_kick(IDSTS_FBE);
    assert_eq!(
        dw.idmac_transfer(ring, DataDir::Read, &segments),
        Err("dw_mshc: IDMAC fatal bus error")
    );
    assert_eq!(regs.get(IDSTS), 0);

    let (mut dw, regs, _dma, _log) = setup(16);
    regs.set_idmac_status_on_kick(IDSTS_CES);
    assert_eq!(dw.idmac_transfer(ring, DataDir::Read, &segments), Err("dw_mshc: IDMAC card error"));
    assert_eq!(regs.get(IDSTS) & IDSTS_CES, 0);

    let (mut dw, regs, _dma, _log) = setup(4);
    regs.set_idmac_status_on_kick(0);
    assert_eq!(dw.idmac_transfer(ring, DataDir::Read, &segments), Err("dw_mshc: IDMAC timeout"));

    assert_eq!(dw.idmac_transfer(ring, DataDir::Read, &[]), Err("dw_mshc: no DMA segments"));
    assert_eq!(
        dw.idmac_transfer(ring, DataDir::Read, &[DmaSegment::new(0, 0)]),
        Err("dw_mshc: zero-length DMA segment")
    );
    assert_eq!(
        dw.idmac_transfer(ring, DataDir::Read, &[DmaSegment::new(1u64 << 32, 4)]),
        Err("dw_mshc: DMA address exceeds 32 bits")
    );
}

#[test]
fn sdio_cmd53_dma_transfer() {
    let (mut dw, regs, dma, log) = setup(64);
    let ring = 0x5000_0000u64;
    let req = SdioCmd53 {
        write: false,
        func: 1,
        block_mode: true,
        incr_addr: true,
        addr: 0x80,
        count: 2,
        block_size: 4,
    };
    let segments = [DmaSegment::new(0x6000_0000, 4), DmaSegment::new(0x6000_0100, 4)];
    regs.set_idmac_status_on_kick(IDSTS_RI);
    assert_eq!(dw.sdio_cmd53_dma(req, ring, &segments), Ok(()));
    assert_eq!(regs.get(BLKSIZ), 4);
    assert_eq!(regs.get(BYTCNT), 8);
    assert_eq!(regs.last_write(CMDARG), Some(req.arg()));
    let cmd53 = regs.last_write(CMD).unwrap();
    assert_eq!(cmd53 & 0x3F, 53);
    assert_eq!(cmd53 & (CMD_DATA_EXP | CMD_DATA_WRITE), CMD_DATA_EXP);
    let desc0 = dma.desc(ring).unwrap();
    let desc1 = dma.desc(ring + 16).unwrap();
    assert_eq!(desc0.des0, DES0_OWN | DES0_DIC | DES0_CHAIN | DES0_FIRST);
    assert_eq!(desc0.des2, 0x6000_0000);
    assert_eq!(desc0.des3, (ring + 16) as u32);
    assert_eq!(desc1.des0, DES0_OWN | DES0_LAST);
    assert_eq!(desc1.des2, 0x6000_0100);

    let events = log.borrow().clone();
    let kick = events.iter().position(|e| *e == Event::RegWrite(PLDMND, PLDMND_POLL)).unwrap();
    let last_sync_dev = events.iter().rposition(|e| matches!(e, Event::SyncDevice(..))).unwrap();
    let first_sync_cpu = events.iter().position(|e| matches!(e, Event::SyncCpu(..))).unwrap();
    assert!(last_sync_dev < kick);
    assert!(kick < first_sync_cpu);

    let bad = SdioCmd53 { count: 3, ..req };
    assert_eq!(dw.sdio_cmd53_dma(bad, ring, &segments), Err("dw_mshc: transfer length mismatch"));
}

#[test]
fn sdio_int_enable_and_ack() {
    let (dw, regs, _dma, _log) = setup(8);
    regs.set(INTMASK, 0x1);
    dw.enable_sdio_int(true);
    assert_eq!(regs.get(INTMASK), 0x1 | RINTSTS_SDIO_INT);
    regs.set(RINTSTS, RINTSTS_SDIO_INT | 0x1);
    assert!(dw.sdio_int_pending());
    dw.ack_sdio_int();
    assert_eq!(regs.get(RINTSTS), 0x1);
    assert!(!dw.sdio_int_pending());
    dw.enable_sdio_int(false);
    assert_eq!(regs.get(INTMASK), 0x1);
}

#[test]
fn command_and_data_errors_are_reported() {
    let (dw, regs, _dma, _log) = setup(4);
    regs.set_cmd_timeout(true);
    assert_eq!(dw.sd_cmd3(), Err("dw_mshc: command timeout"));

    let (dw, regs, _dma, _log) = setup(16);
    regs.set_cmd_error(RINTSTS_RTO);
    assert_eq!(dw.sd_cmd17(0), Err("dw_mshc: response timeout"));
    assert_eq!(regs.get(RINTSTS), 0);

    let (dw, regs, _dma, _log) = setup(16);
    regs.set_cmd_error(RINTSTS_RCRC);
    assert_eq!(dw.sd_cmd3(), Err("dw_mshc: response CRC error"));
    assert_eq!(regs.get(RINTSTS), 0);

    let (dw, regs, _dma, _log) = setup(16);
    regs.setup_rx(&[0x1234_5678]);
    regs.set(RINTSTS, RINTSTS_RXDR | RINTSTS_DCRC);
    let mut buf = [0u8; 4];
    assert_eq!(dw.pio_read(&mut buf), Err("dw_mshc: data CRC error"));
    assert_eq!(regs.get(RINTSTS), 0);
}
