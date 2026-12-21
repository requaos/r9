use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::vec::Vec;

use crate::rk3588_aux::*;

struct MemMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    writes: RefCell<Vec<(usize, u32)>>,
}

impl MemMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            writes: RefCell::new(Vec::new()),
        }
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }
}

impl Mmio32 for MemMmio {
    fn read32(&self, off: usize) -> u32 {
        self.reg(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.writes.borrow_mut().push((off, val));
        self.regs.borrow_mut().insert(off, val);
    }
}

struct TrngMock {
    words: [u32; 8],
    next: Cell<usize>,
    ready: Cell<bool>,
    stuck: bool,
    stat_reads: Cell<usize>,
    data_reads: Cell<usize>,
    writes: RefCell<Vec<(usize, u32)>>,
}

impl TrngMock {
    fn new(stuck: bool) -> Self {
        Self {
            words: [
                0xDEAD_BEEF,
                0x0123_4567,
                0x89AB_CDEF,
                0x0F1E_2D3C,
                0x4B5A_6978,
                0xFEDC_BA98,
                0x7654_3210,
                0xA5A5_5A5A,
            ],
            next: Cell::new(0),
            ready: Cell::new(false),
            stuck,
            stat_reads: Cell::new(0),
            data_reads: Cell::new(0),
            writes: RefCell::new(Vec::new()),
        }
    }
}

impl Mmio32 for TrngMock {
    fn read32(&self, off: usize) -> u32 {
        match off {
            RNG_STAT => {
                self.stat_reads.set(self.stat_reads.get() + 1);
                if self.ready.get() {
                    RNG_STAT_READY
                } else {
                    0
                }
            }
            RNG_DATA => {
                let idx = self.next.get();
                self.next.set(idx + 1);
                self.data_reads.set(self.data_reads.get() + 1);
                self.words[idx.min(self.words.len() - 1)]
            }
            _ => 0,
        }
    }

    fn write32(&self, off: usize, val: u32) {
        self.writes.borrow_mut().push((off, val));
        if off == RNG_CTRL {
            self.ready.set(!self.stuck && val == RNG_CTRL_RAND);
        }
    }
}

#[test]
fn trng_harvests_eight_words() {
    let mock = TrngMock::new(false);
    let trng = RkTrng::new(&mock);
    let mut out = [0u8; 32];
    assert_eq!(trng.harvest(&mut out), Ok(()));
    for (i, chunk) in out.chunks_exact(4).enumerate() {
        let word = u32::from_le_bytes(chunk.try_into().unwrap());
        assert_eq!(word, mock.words[i]);
    }
    assert_eq!(mock.data_reads.get(), 8);
    assert_eq!(mock.stat_reads.get(), 8);

    let mut expected = Vec::new();
    for _ in 0..8 {
        expected.push((RNG_CTRL, RNG_CTRL_RAND));
    }
    expected.push((RNG_CTRL, RNG_CTRL_NOP));
    assert_eq!(mock.writes.borrow().as_slice(), expected.as_slice());
}

#[test]
fn trng_timeout_is_bounded() {
    let mock = TrngMock::new(true);
    let trng = RkTrng::new(&mock);
    let mut out = [0u8; 32];
    assert_eq!(
        trng.harvest(&mut out),
        Err("rk3588 trng: timeout")
    );
    assert_eq!(out, [0u8; 32]);
    assert_eq!(mock.stat_reads.get(), RNG_MAX_POLLS);
    assert_eq!(mock.data_reads.get(), 0);
    assert_eq!(
        mock.writes.borrow().as_slice(),
        [(RNG_CTRL, RNG_CTRL_RAND), (RNG_CTRL, RNG_CTRL_NOP)].as_slice()
    );
}

#[test]
fn wdt_enable_period_and_kick_sequence() {
    let mmio = MemMmio::new();
    mmio.regs.borrow_mut().insert(WDT_TORR, 0xA0);
    mmio.regs.borrow_mut().insert(WDT_CR, WDT_CR_IRQ_MASK);
    let wdt = DwWdt::new(&mmio);

    assert_eq!(wdt.set_period(0x0B), Ok(()));
    assert_eq!(mmio.reg(WDT_TORR), 0xAB);
    assert_eq!(
        wdt.set_period(WDT_TORR_MAX + 1),
        Err("rk3588 wdt: period out of range")
    );
    assert_eq!(mmio.writes.borrow().len(), 1);

    wdt.enable();
    assert_eq!(mmio.reg(WDT_CR), WDT_CR_ENABLE | WDT_CR_RESET_PULSE);
    wdt.kick();
    assert_eq!(mmio.reg(WDT_CRR), WDT_CRR_RESTART);

    assert_eq!(
        mmio.writes.borrow().as_slice(),
        [
            (WDT_TORR, 0xAB),
            (WDT_CR, WDT_CR_ENABLE | WDT_CR_RESET_PULSE),
            (WDT_CRR, WDT_CRR_RESTART),
        ]
        .as_slice()
    );

    wdt.disable();
    assert_eq!(mmio.reg(WDT_CR) & WDT_CR_ENABLE, 0);
}

#[test]
fn wdt_trigger_reset_uses_shortest_period_and_restart_key() {
    let mmio = MemMmio::new();
    mmio.regs.borrow_mut().insert(WDT_TORR, 0x50);
    mmio.regs.borrow_mut().insert(WDT_CR, WDT_CR_IRQ_MASK);
    let wdt = DwWdt::new(&mmio);

    wdt.trigger_reset();

    assert_eq!(
        mmio.writes.borrow().as_slice(),
        [
            (WDT_TORR, 0x50),
            (WDT_CR, WDT_CR_ENABLE | WDT_CR_RESET_PULSE),
            (WDT_CRR, WDT_CRR_RESTART),
        ]
        .as_slice()
    );
    assert_eq!(mmio.reg(WDT_TORR) & WDT_TORR_MASK, 0);
    assert_eq!(mmio.reg(WDT_CR), WDT_CR_ENABLE | WDT_CR_RESET_PULSE);
    assert_eq!(mmio.reg(WDT_CRR), WDT_CRR_RESTART);
}

struct I2cMock {
    regs: RefCell<BTreeMap<usize, u32>>,
    writes: RefCell<Vec<(usize, u32)>>,
    tx_words: RefCell<Vec<u32>>,
    rx_bytes: RefCell<Vec<u8>>,
    rx_pos: Cell<usize>,
    last_tx: RefCell<Vec<u8>>,
    last_mode: Cell<u32>,
    nak: Cell<bool>,
    silent: Cell<bool>,
    ipd_reads: Cell<usize>,
}

impl I2cMock {
    fn new(rx: &[u8]) -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            writes: RefCell::new(Vec::new()),
            tx_words: RefCell::new(Vec::new()),
            rx_bytes: RefCell::new(rx.to_vec()),
            rx_pos: Cell::new(0),
            last_tx: RefCell::new(Vec::new()),
            last_mode: Cell::new(0),
            nak: Cell::new(false),
            silent: Cell::new(false),
            ipd_reads: Cell::new(0),
        }
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn set_ipd_bits(&self, bits: u32) {
        let cur = self.reg(I2C_IPD);
        self.regs.borrow_mut().insert(I2C_IPD, cur | bits);
    }

    fn start(&self) {
        let tx_count = self.reg(I2C_TXCNT) as usize;
        let words = core::mem::take(&mut *self.tx_words.borrow_mut());
        let mut bytes = Vec::new();
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.truncate(tx_count);
        *self.last_tx.borrow_mut() = bytes;

        let con = self.reg(I2C_CON);
        let mode = (con & I2C_CON_MODE_MASK) >> I2C_CON_MODE_SHIFT;
        self.last_mode.set(mode);
        self.rx_pos.set(0);

        if self.nak.get() {
            self.set_ipd_bits(I2C_INT_NAKRCV);
            self.regs.borrow_mut().insert(I2C_ST, I2C_ST_NAK);
            return;
        }
        if self.silent.get() {
            return;
        }
        if mode == I2C_MODE_MRX {
            self.set_ipd_bits(I2C_INT_MBRF);
        } else {
            self.set_ipd_bits(I2C_INT_MBTF);
        }
    }
}

impl Mmio32 for I2cMock {
    fn read32(&self, off: usize) -> u32 {
        match off {
            I2C_IPD => {
                self.ipd_reads.set(self.ipd_reads.get() + 1);
                self.reg(off)
            }
            I2C_RXDATA => {
                let pos = self.rx_pos.get();
                self.rx_pos.set(pos + 4);
                let rx = self.rx_bytes.borrow();
                let mut word = 0u32;
                for (i, byte) in rx.iter().skip(pos).take(4).enumerate() {
                    word |= u32::from(*byte) << (i * 8);
                }
                word
            }
            _ => self.reg(off),
        }
    }

    fn write32(&self, off: usize, val: u32) {
        self.writes.borrow_mut().push((off, val));
        match off {
            I2C_IPD => {
                let cur = self.reg(off);
                self.regs.borrow_mut().insert(off, cur & !val);
            }
            I2C_TXDATA => {
                self.regs.borrow_mut().insert(off, val);
                self.tx_words.borrow_mut().push(val);
            }
            I2C_CON => {
                self.regs.borrow_mut().insert(off, val);
                if val & I2C_CON_START != 0 && val & I2C_CON_EN != 0 {
                    self.start();
                } else if val & I2C_CON_STOP != 0 {
                    self.set_ipd_bits(I2C_INT_STOP);
                }
            }
            _ => {
                self.regs.borrow_mut().insert(off, val);
            }
        }
    }
}

#[test]
fn i2c_clkdiv_calculation() {
    assert_eq!(
        i2c_clkdiv(200_000_000, 100_000),
        Ok((124 << 16) | 124)
    );
    assert_eq!(i2c_clkdiv(200_000_000, 400_000), Ok((31 << 16) | 30));
    assert_eq!(i2c_clkdiv(200_000_000, 0), Err("rk3588 i2c: zero scl"));
    assert_eq!(
        i2c_clkdiv(0, 100_000),
        Err("rk3588 i2c: divider out of range")
    );
    assert_eq!(
        i2c_clkdiv(200_000_000, 100),
        Err("rk3588 i2c: divider out of range")
    );
}

#[test]
fn i2c_tx_write_and_mrx_read_transaction() {
    let rx = [0x26, 0x12, 0x34, 0x05, 0x20, 0x12, 0x26];
    let mock = I2cMock::new(&rx);
    let i2c = RkI2c::new(&mock);
    assert_eq!(i2c.init(200_000_000, 100_000), Ok(()));
    assert_eq!(mock.reg(I2C_CLKDIV), (124 << 16) | 124);

    assert_eq!(i2c.write(0x51, &[0x02, 0x00, 0x26]), Ok(()));
    assert_eq!(mock.last_tx.borrow().as_slice(), &[0x02, 0x00, 0x26]);
    assert_eq!(mock.last_mode.get(), I2C_MODE_TX);
    assert_eq!(mock.reg(I2C_MRXADDR), (0x51 << 1) | I2C_MRXADDR_VALID0);
    assert_eq!(mock.reg(I2C_TXCNT), 3);
    assert_eq!(mock.reg(I2C_TXDATA), 0x0026_0002);
    assert_eq!(mock.reg(I2C_IEN), 0);
    assert_eq!(mock.reg(I2C_IPD), 0);
    let con = mock.reg(I2C_CON);
    assert_eq!(con & I2C_CON_START, 0);
    assert_ne!(con & I2C_CON_STOP, 0);

    let mut out = [0u8; 7];
    assert_eq!(i2c.write_read(0x51, &[0x02], &mut out), Ok(()));
    assert_eq!(out, rx);
    assert_eq!(mock.last_tx.borrow().as_slice(), &[0x02]);
    assert_eq!(mock.last_mode.get(), I2C_MODE_MRX);
    assert_eq!(
        mock.reg(I2C_MRXADDR),
        (0x51 << 1) | 1 | I2C_MRXADDR_VALID0
    );
    assert_eq!(mock.reg(I2C_MRXCNT), 7);
    assert_eq!(mock.reg(I2C_TXCNT), 1);
    assert_eq!(mock.reg(I2C_IEN), 0);
    assert_eq!(mock.reg(I2C_IPD), 0);
    let con = mock.reg(I2C_CON);
    assert_eq!(con & I2C_CON_START, 0);
    assert_ne!(con & I2C_CON_STOP, 0);
}

#[test]
fn i2c_nak_and_timeout_handling() {
    let mock = I2cMock::new(&[]);
    let i2c = RkI2c::new(&mock);
    assert_eq!(i2c.init(200_000_000, 100_000), Ok(()));

    mock.nak.set(true);
    assert_eq!(i2c.write(0x51, &[0x02]), Err("rk3588 i2c: nak"));
    assert_eq!(mock.reg(I2C_IEN), 0);
    assert_eq!(mock.reg(I2C_IPD), 0);
    assert_ne!(mock.reg(I2C_CON) & I2C_CON_STOP, 0);

    let mut out = [0xAAu8; 4];
    assert_eq!(
        i2c.write_read(0x51, &[0x02], &mut out),
        Err("rk3588 i2c: nak")
    );
    assert_eq!(out, [0xAAu8; 4]);
    assert_eq!(mock.reg(I2C_IPD), 0);

    mock.nak.set(false);
    mock.silent.set(true);
    assert_eq!(
        i2c.write_read(0x51, &[0x02], &mut out),
        Err("rk3588 i2c: timeout")
    );
    assert!(mock.ipd_reads.get() <= 2 * I2C_MAX_POLLS);
    assert_eq!(mock.reg(I2C_IPD), 0);
    assert_eq!(
        i2c.write(0x80, &[0x00]),
        Err("rk3588 i2c: invalid address")
    );
    assert_eq!(
        i2c.write(0x51, &[]),
        Err("rk3588 i2c: invalid tx length")
    );
    assert_eq!(
        i2c.write_read(0x51, &[0x02], &mut []),
        Err("rk3588 i2c: invalid rx length")
    );
}

#[test]
fn hym8563_bcd_and_voltage_low() {
    assert_eq!(bcd_encode(0), Ok(0x00));
    assert_eq!(bcd_encode(59), Ok(0x59));
    assert_eq!(bcd_encode(99), Ok(0x99));
    assert_eq!(
        bcd_encode(100),
        Err("hym8563: bcd value out of range")
    );
    assert_eq!(bcd_decode(0x59), Ok(59));
    assert_eq!(bcd_decode(0x5A), Err("hym8563: invalid bcd"));
    assert_eq!(bcd_decode(0xA5), Err("hym8563: invalid bcd"));
    assert!(!voltage_low(0x45));
    assert!(voltage_low(0xC5));

    let regs = [0x80 | 0x45, 0x59, 0x23, 0x31, 0x00, 0x12, 0x24];
    let (time, vl) = decode_regs(&regs).unwrap();
    assert!(vl);
    assert_eq!(time, DateTime::new(2024, 12, 31, 23, 59, 45));
}

#[test]
fn hym8563_leap_year_round_trip() {
    let cases = [
        DateTime::new(2000, 1, 1, 0, 0, 0),
        DateTime::new(2000, 2, 29, 0, 0, 0),
        DateTime::new(2024, 2, 29, 12, 34, 56),
        DateTime::new(2026, 5, 12, 8, 7, 6),
        DateTime::new(2026, 12, 31, 23, 59, 59),
        DateTime::new(2099, 12, 31, 23, 59, 59),
        DateTime::new(1999, 12, 31, 23, 59, 59),
    ];
    for time in cases {
        let regs = encode_regs(&time).unwrap();
        let (decoded, vl) = decode_regs(&regs).unwrap();
        assert_eq!(decoded, time);
        assert!(!vl);
        let unix = time.to_unix().unwrap();
        assert_eq!(DateTime::from_unix(unix).unwrap(), time);
    }

    assert_eq!(
        encode_regs(&DateTime::new(2026, 5, 12, 8, 7, 6)).unwrap(),
        [0x06, 0x07, 0x08, 0x12, 0x02, 0x05, 0x26]
    );
    let leap_regs = encode_regs(&DateTime::new(2000, 2, 29, 0, 0, 0)).unwrap();
    assert_eq!(leap_regs[3], 0x29);
    assert_eq!(leap_regs[5], 0x02);

    assert_eq!(DateTime::new(1970, 1, 1, 0, 0, 0).to_unix(), Ok(0));
    assert_eq!(
        DateTime::from_unix(0),
        Ok(DateTime::new(1970, 1, 1, 0, 0, 0))
    );
    assert_eq!(
        DateTime::new(2000, 1, 1, 0, 0, 0).to_unix(),
        Ok(946_684_800)
    );
    assert_eq!(
        DateTime::new(2024, 2, 29, 0, 0, 0).to_unix(),
        Ok(1_709_164_800)
    );
    assert_eq!(
        DateTime::from_unix(1_709_164_800),
        Ok(DateTime::new(2024, 2, 29, 0, 0, 0))
    );

    assert_eq!(DateTime::new(2024, 2, 29, 0, 0, 0).weekday(), 4);
    assert_eq!(DateTime::new(2000, 1, 1, 0, 0, 0).weekday(), 6);
    assert_eq!(DateTime::new(2026, 5, 12, 8, 7, 6).weekday(), 2);
    assert_eq!(DateTime::new(1970, 1, 1, 0, 0, 0).weekday(), 4);

    assert!(!is_leap_year(1900));
    assert!(is_leap_year(2000));
    assert!(is_leap_year(2024));
    assert!(is_leap_year(2400));
    assert!(!is_leap_year(2026));
    assert!(!is_leap_year(2099));
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2026, 2), 28);
    assert_eq!(days_in_month(2024, 4), 30);
    assert_eq!(days_in_month(2024, 13), 0);
}

#[test]
fn hym8563_rejects_invalid_dates() {
    let bad_day = DateTime::new(2023, 2, 29, 0, 0, 0);
    assert!(encode_regs(&bad_day).is_err());
    assert!(bad_day.to_unix().is_err());

    let bad_month = DateTime::new(2024, 13, 1, 0, 0, 0);
    assert!(encode_regs(&bad_month).is_err());

    let bad_hour = DateTime::new(2024, 1, 1, 24, 0, 0);
    assert!(encode_regs(&bad_hour).is_err());

    let bad_year = DateTime::new(2100, 1, 1, 0, 0, 0);
    assert!(encode_regs(&bad_year).is_err());

    assert_eq!(
        DateTime::from_unix(-2_208_988_801),
        Err("hym8563: unix time out of range")
    );
    assert_eq!(
        DateTime::from_unix(4_102_444_800),
        Err("hym8563: unix time out of range")
    );

    let mut bad_regs = [0x06, 0x07, 0x08, 0x12, 0x02, 0x05, 0x26];
    bad_regs[0] = 0x1A;
    assert_eq!(decode_regs(&bad_regs), Err("hym8563: invalid bcd"));
}

#[test]
fn hym8563_i2c_read_and_set_time() {
    let regs = [0x80 | 0x45, 0x59, 0x23, 0x31, 0x00, 0x12, 0x24];
    let mock = I2cMock::new(&regs);
    let i2c = RkI2c::new(&mock);
    assert_eq!(i2c.init(200_000_000, 100_000), Ok(()));

    let (time, vl) = hym8563_read_time(&i2c).unwrap();
    assert!(vl);
    assert_eq!(time, DateTime::new(2024, 12, 31, 23, 59, 45));
    assert_eq!(
        mock.last_tx.borrow().as_slice(),
        [HYM8563_REG_SECONDS].as_slice()
    );
    assert_eq!(mock.last_mode.get(), I2C_MODE_MRX);
    assert_eq!(mock.reg(I2C_MRXCNT), 7);

    let set = DateTime::new(2026, 5, 12, 8, 7, 6);
    assert_eq!(hym8563_set_time(&i2c, &set), Ok(()));
    assert_eq!(
        mock.last_tx.borrow().as_slice(),
        [0x02, 0x06, 0x07, 0x08, 0x12, 0x02, 0x05, 0x26].as_slice()
    );
    assert_eq!(mock.last_mode.get(), I2C_MODE_TX);
}
