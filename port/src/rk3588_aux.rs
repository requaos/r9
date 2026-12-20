//! RK3588 auxiliary peripherals: TRNG, DW watchdog, I2C v2 and HYM8563 RTC.
//!
//! All drivers operate over the [`Mmio32`] register seam, so they contain no
//! unsafe code and run in `no_std` builds.

use crate::Result;

pub const RK3588_TRNG_BASE: usize = 0xFE37_8000;
pub const RK3588_WDT_BASE: usize = 0xFEAF_0000;
pub const RK3588_I2C6_BASE: usize = 0xFEC8_0000;

pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: Mmio32 + ?Sized> Mmio32 for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

// ---------------------------------------------------------------------------
// RK3588 TRNG (0xFE37_8000)
// ---------------------------------------------------------------------------

/// CTRL 0x00, STAT 0x08, DATA 0x10. Writing 0x1 to CTRL requests one 32-bit
/// sample; writing 0x0 stops the generator. STAT bit 0 reports data ready.
pub const RNG_CTRL: usize = 0x00;
pub const RNG_STAT: usize = 0x08;
pub const RNG_DATA: usize = 0x10;
pub const RNG_CTRL_NOP: u32 = 0x00;
pub const RNG_CTRL_RAND: u32 = 0x01;
pub const RNG_STAT_READY: u32 = 1 << 0;
pub const RNG_MAX_POLLS: usize = 10_000;

pub struct RkTrng<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> RkTrng<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    /// Harvest eight 32-bit entropy words into `out` in little-endian order.
    pub fn harvest(&self, out: &mut [u8; 32]) -> Result<()> {
        for chunk in out.chunks_exact_mut(4) {
            self.mmio.write32(RNG_CTRL, RNG_CTRL_RAND);
            let mut ready = false;
            for _ in 0..RNG_MAX_POLLS {
                if self.mmio.read32(RNG_STAT) & RNG_STAT_READY != 0 {
                    ready = true;
                    break;
                }
            }
            if !ready {
                self.mmio.write32(RNG_CTRL, RNG_CTRL_NOP);
                return Err("rk3588 trng: timeout");
            }
            let word = self.mmio.read32(RNG_DATA);
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        self.mmio.write32(RNG_CTRL, RNG_CTRL_NOP);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Synopsys DW watchdog (0xFEAF_0000)
// ---------------------------------------------------------------------------

/// Register offsets for the RK3588 DW WDT integration: TORR 0x00, CRR 0x08,
/// CR 0x0C. TORR[3:0] selects the timeout period; CR bit 0 enables the
/// counter, bit 1 routes timeout to the reset pulse, bit 2 masks interrupts.
/// CRR only accepts the documented restart key 0x76.
pub const WDT_TORR: usize = 0x00;
pub const WDT_CRR: usize = 0x08;
pub const WDT_CR: usize = 0x0C;
pub const WDT_CRR_RESTART: u32 = 0x76;
pub const WDT_CR_ENABLE: u32 = 1 << 0;
pub const WDT_CR_RESET_PULSE: u32 = 1 << 1;
pub const WDT_CR_IRQ_MASK: u32 = 1 << 2;
pub const WDT_TORR_MASK: u32 = 0x0F;
pub const WDT_TORR_MAX: u8 = 0x0F;

pub struct DwWdt<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> DwWdt<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    /// Select the timeout period index in TORR[3:0], preserving reserved bits.
    pub fn set_period(&self, period: u8) -> Result<()> {
        if period > WDT_TORR_MAX {
            return Err("rk3588 wdt: period out of range");
        }
        let torr = self.mmio.read32(WDT_TORR);
        self.mmio.write32(WDT_TORR, (torr & !WDT_TORR_MASK) | u32::from(period));
        Ok(())
    }

    /// Enable the watchdog with reset-pulse output and interrupts unmasked.
    pub fn enable(&self) {
        let cr = self.mmio.read32(WDT_CR);
        let cr = (cr & !WDT_CR_IRQ_MASK) | WDT_CR_ENABLE | WDT_CR_RESET_PULSE;
        self.mmio.write32(WDT_CR, cr);
    }

    pub fn disable(&self) {
        let cr = self.mmio.read32(WDT_CR);
        self.mmio.write32(WDT_CR, cr & !WDT_CR_ENABLE);
    }

    pub fn kick(&self) {
        self.mmio.write32(WDT_CRR, WDT_CRR_RESTART);
    }

    /// Force a reset without a second CRR key: select the shortest timeout
    /// (TORR=0), enable the reset-pulse output with interrupts unmasked, then
    /// reload the counter with the restart key so it expires immediately.
    pub fn trigger_reset(&self) {
        let torr = self.mmio.read32(WDT_TORR);
        self.mmio.write32(WDT_TORR, torr & !WDT_TORR_MASK);
        let cr = self.mmio.read32(WDT_CR);
        let cr = (cr & !WDT_CR_IRQ_MASK) | WDT_CR_ENABLE | WDT_CR_RESET_PULSE;
        self.mmio.write32(WDT_CR, cr);
        self.kick();
    }
}

// ---------------------------------------------------------------------------
// Rockchip I2C v2 (i2c6 @ 0xFEC8_0000)
// ---------------------------------------------------------------------------

/// I2C v2 registers: CON 0x00, CLKDIV 0x04, MRXADDR 0x08, MRXCNT 0x0C,
/// IEN 0x10, IPD 0x14, FCNT 0x18, TXCNT 0x1C, RXDATA 0x20, TXDATA 0x24,
/// ST 0x28, INT 0x2C.
pub const I2C_CON: usize = 0x00;
pub const I2C_CLKDIV: usize = 0x04;
pub const I2C_MRXADDR: usize = 0x08;
pub const I2C_MRXCNT: usize = 0x0C;
pub const I2C_IEN: usize = 0x10;
pub const I2C_IPD: usize = 0x14;
pub const I2C_FCNT: usize = 0x18;
pub const I2C_TXCNT: usize = 0x1C;
pub const I2C_RXDATA: usize = 0x20;
pub const I2C_TXDATA: usize = 0x24;
pub const I2C_ST: usize = 0x28;
pub const I2C_INT: usize = 0x2C;

pub const I2C_CON_EN: u32 = 1 << 0;
pub const I2C_CON_MODE_SHIFT: u32 = 1;
pub const I2C_CON_MODE_MASK: u32 = 0b11 << I2C_CON_MODE_SHIFT;
pub const I2C_MODE_TX: u32 = 0;
pub const I2C_MODE_MRX: u32 = 1;
pub const I2C_MODE_RX: u32 = 2;
pub const I2C_CON_START: u32 = 1 << 3;
pub const I2C_CON_STOP: u32 = 1 << 4;
pub const I2C_CON_LASTACK: u32 = 1 << 5;
pub const I2C_CON_ACTACK: u32 = 1 << 6;

pub const I2C_MRXADDR_VALID0: u32 = 1 << 24;

pub const I2C_INT_BTF: u32 = 1 << 0;
pub const I2C_INT_BRF: u32 = 1 << 1;
pub const I2C_INT_MBTF: u32 = 1 << 2;
pub const I2C_INT_MBRF: u32 = 1 << 3;
pub const I2C_INT_START: u32 = 1 << 4;
pub const I2C_INT_STOP: u32 = 1 << 5;
pub const I2C_INT_NAKRCV: u32 = 1 << 6;
pub const I2C_INT_ALL: u32 = 0x7F;

pub const I2C_ST_BUSY: u32 = 1 << 0;
pub const I2C_ST_NAK: u32 = 1 << 1;

pub const I2C_MAX_XFER: usize = 32;
pub const I2C_MAX_POLLS: usize = 10_000;

/// Compute CLKDIV for a target SCL rate. The low and high halves are
/// `(div - 1)` values with period `8 * (low + high + 2)` input clocks.
pub fn i2c_clkdiv(i2c_clk_hz: u32, scl_hz: u32) -> Result<u32> {
    if scl_hz == 0 {
        return Err("rk3588 i2c: zero scl");
    }
    let denom = u64::from(scl_hz) * 8;
    let total = u64::from(i2c_clk_hz).div_ceil(denom);
    if total < 2 {
        return Err("rk3588 i2c: divider out of range");
    }
    let low = total / 2;
    let high = total - low;
    if high > 0x1_0000 {
        return Err("rk3588 i2c: divider out of range");
    }
    Ok((((high - 1) as u32) << 16) | (low - 1) as u32)
}

pub struct RkI2c<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> RkI2c<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn init(&self, i2c_clk_hz: u32, scl_hz: u32) -> Result<()> {
        let clkdiv = i2c_clkdiv(i2c_clk_hz, scl_hz)?;
        self.mmio.write32(I2C_CLKDIV, clkdiv);
        self.mmio.write32(I2C_IEN, 0);
        self.mmio.write32(I2C_IPD, I2C_INT_ALL);
        Ok(())
    }

    fn tx_data(&self, data: &[u8]) -> Result<()> {
        if data.is_empty() || data.len() > I2C_MAX_XFER {
            return Err("rk3588 i2c: invalid tx length");
        }
        for chunk in data.chunks(4) {
            let mut word = 0u32;
            for (i, byte) in chunk.iter().enumerate() {
                word |= u32::from(*byte) << (i * 8);
            }
            self.mmio.write32(I2C_TXDATA, word);
        }
        self.mmio.write32(I2C_TXCNT, data.len() as u32);
        Ok(())
    }

    fn rx_data(&self, rx: &mut [u8]) -> Result<()> {
        if rx.is_empty() || rx.len() > I2C_MAX_XFER {
            return Err("rk3588 i2c: invalid rx length");
        }
        for chunk in rx.chunks_mut(4) {
            let word = self.mmio.read32(I2C_RXDATA);
            for (i, slot) in chunk.iter_mut().enumerate() {
                *slot = ((word >> (i * 8)) & 0xFF) as u8;
            }
        }
        Ok(())
    }

    fn wait_int(&self, done: u32) -> Result<()> {
        for _ in 0..I2C_MAX_POLLS {
            let ipd = self.mmio.read32(I2C_IPD);
            if ipd & I2C_INT_NAKRCV != 0 {
                return Err("rk3588 i2c: nak");
            }
            if ipd & done != 0 {
                return Ok(());
            }
        }
        Err("rk3588 i2c: timeout")
    }

    fn finish(&self, con: u32) {
        self.mmio.write32(I2C_IEN, 0);
        self.mmio.write32(I2C_CON, (con & !I2C_CON_START) | I2C_CON_STOP);
        self.mmio.write32(I2C_IPD, I2C_INT_ALL);
    }

    /// 7-bit addressed master write.
    pub fn write(&self, addr: u8, data: &[u8]) -> Result<()> {
        if addr > 0x7F {
            return Err("rk3588 i2c: invalid address");
        }
        if data.is_empty() || data.len() > I2C_MAX_XFER {
            return Err("rk3588 i2c: invalid tx length");
        }
        self.mmio.write32(I2C_IEN, 0);
        self.mmio.write32(I2C_IPD, I2C_INT_ALL);
        let mrxaddr = (u32::from(addr) << 1) | I2C_MRXADDR_VALID0;
        self.mmio.write32(I2C_MRXADDR, mrxaddr);
        self.tx_data(data)?;
        let con = I2C_CON_EN
            | (I2C_MODE_TX << I2C_CON_MODE_SHIFT)
            | I2C_CON_START
            | I2C_CON_ACTACK;
        self.mmio.write32(I2C_IEN, I2C_INT_MBTF | I2C_INT_NAKRCV);
        self.mmio.write32(I2C_CON, con);
        let res = self.wait_int(I2C_INT_MBTF);
        self.finish(con);
        res
    }

    /// Combined write-then-read (mixed MRX mode): transmit `tx`, issue a
    /// repeated START, then receive `rx`.
    pub fn write_read(&self, addr: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
        if addr > 0x7F {
            return Err("rk3588 i2c: invalid address");
        }
        if tx.is_empty() || tx.len() > I2C_MAX_XFER {
            return Err("rk3588 i2c: invalid tx length");
        }
        if rx.is_empty() || rx.len() > I2C_MAX_XFER {
            return Err("rk3588 i2c: invalid rx length");
        }
        self.mmio.write32(I2C_IEN, 0);
        self.mmio.write32(I2C_IPD, I2C_INT_ALL);
        let mrxaddr = (u32::from(addr) << 1) | 1 | I2C_MRXADDR_VALID0;
        self.mmio.write32(I2C_MRXADDR, mrxaddr);
        self.mmio.write32(I2C_MRXCNT, rx.len() as u32);
        self.tx_data(tx)?;
        let con = I2C_CON_EN
            | (I2C_MODE_MRX << I2C_CON_MODE_SHIFT)
            | I2C_CON_START
            | I2C_CON_ACTACK
            | I2C_CON_LASTACK;
        self.mmio.write32(I2C_IEN, I2C_INT_MBRF | I2C_INT_NAKRCV);
        self.mmio.write32(I2C_CON, con);
        let res = self.wait_int(I2C_INT_MBRF);
        let rd = if res.is_ok() {
            self.rx_data(rx)
        } else {
            res
        };
        self.finish(con);
        rd
    }
}

// ---------------------------------------------------------------------------
// HYM8563 RTC (I2C 0x51)
// ---------------------------------------------------------------------------

pub const HYM8563_ADDR: u8 = 0x51;
pub const HYM8563_REG_CTRL1: u8 = 0x00;
pub const HYM8563_REG_CTRL2: u8 = 0x01;
pub const HYM8563_REG_SECONDS: u8 = 0x02;
pub const HYM8563_REG_MINUTES: u8 = 0x03;
pub const HYM8563_REG_HOURS: u8 = 0x04;
pub const HYM8563_REG_DAYS: u8 = 0x05;
pub const HYM8563_REG_WEEKDAYS: u8 = 0x06;
pub const HYM8563_REG_MONTHS: u8 = 0x07;
pub const HYM8563_REG_YEARS: u8 = 0x08;
pub const HYM8563_SECONDS_VL: u8 = 0x80;
pub const HYM8563_MONTHS_CENTURY: u8 = 0x80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

impl DateTime {
    pub const fn new(
        year: u16,
        month: u8,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
    ) -> Self {
        Self {
            year,
            month,
            day,
            hour,
            minute,
            second,
        }
    }

    pub fn validate(&self) -> Result<()> {
        if !(1900..=2099).contains(&self.year) {
            return Err("hym8563: year out of range");
        }
        if !(1..=12).contains(&self.month) {
            return Err("hym8563: month out of range");
        }
        if self.day == 0 || self.day > days_in_month(self.year, self.month) {
            return Err("hym8563: day out of range");
        }
        if self.hour > 23 {
            return Err("hym8563: hour out of range");
        }
        if self.minute > 59 {
            return Err("hym8563: minute out of range");
        }
        if self.second > 59 {
            return Err("hym8563: second out of range");
        }
        Ok(())
    }

    /// Weekday with Sunday = 0 .. Saturday = 6.
    pub fn weekday(&self) -> u8 {
        let days = days_from_civil(
            i64::from(self.year),
            u32::from(self.month),
            u32::from(self.day),
        );
        ((days + 4).rem_euclid(7)) as u8
    }

    pub fn to_unix(&self) -> Result<i64> {
        self.validate()?;
        let days = days_from_civil(
            i64::from(self.year),
            u32::from(self.month),
            u32::from(self.day),
        );
        Ok(days * 86_400
            + i64::from(self.hour) * 3_600
            + i64::from(self.minute) * 60
            + i64::from(self.second))
    }

    pub fn from_unix(secs: i64) -> Result<Self> {
        let days = secs.div_euclid(86_400);
        let rem = secs.rem_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        if !(1900..=2099).contains(&year) {
            return Err("hym8563: unix time out of range");
        }
        let dt = Self {
            year: year as u16,
            month,
            day,
            hour: (rem / 3_600) as u8,
            minute: ((rem % 3_600) / 60) as u8,
            second: (rem % 60) as u8,
        };
        dt.validate()?;
        Ok(dt)
    }
}

pub fn is_leap_year(year: u16) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

pub fn days_in_month(year: u16, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 {
        i64::from(month - 3)
    } else {
        i64::from(month + 9)
    };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(days: i64) -> (i64, u8, u8) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(month <= 2);
    (year, month as u8, day as u8)
}

/// Decode one two-digit packed BCD byte.
pub fn bcd_decode(byte: u8) -> Result<u8> {
    let hi = byte >> 4;
    let lo = byte & 0x0F;
    if hi > 9 || lo > 9 {
        return Err("hym8563: invalid bcd");
    }
    Ok(hi * 10 + lo)
}

/// Encode 0..=99 as packed BCD.
pub fn bcd_encode(value: u8) -> Result<u8> {
    if value > 99 {
        return Err("hym8563: bcd value out of range");
    }
    Ok(((value / 10) << 4) | (value % 10))
}

/// Voltage-low flag: bit 7 of the HYM8563 seconds register.
pub fn voltage_low(seconds_reg: u8) -> bool {
    seconds_reg & HYM8563_SECONDS_VL != 0
}

/// Encode seconds..years into the seven RTC registers 0x02..=0x08.
pub fn encode_regs(time: &DateTime) -> Result<[u8; 7]> {
    time.validate()?;
    let (century, yy) = if time.year >= 2000 {
        (0u8, (time.year - 2000) as u8)
    } else {
        (HYM8563_MONTHS_CENTURY, (time.year - 1900) as u8)
    };
    Ok([
        bcd_encode(time.second)?,
        bcd_encode(time.minute)?,
        bcd_encode(time.hour)?,
        bcd_encode(time.day)?,
        time.weekday(),
        bcd_encode(time.month)? | century,
        bcd_encode(yy)?,
    ])
}

/// Decode the seven RTC registers 0x02..=0x08, returning the time and the
/// VL (voltage-low) flag from the seconds register.
pub fn decode_regs(regs: &[u8; 7]) -> Result<(DateTime, bool)> {
    let vl = voltage_low(regs[0]);
    let second = bcd_decode(regs[0] & !HYM8563_SECONDS_VL)?;
    let minute = bcd_decode(regs[1] & 0x7F)?;
    let hour = bcd_decode(regs[2] & 0x3F)?;
    let day = bcd_decode(regs[3] & 0x3F)?;
    let century = regs[5] & HYM8563_MONTHS_CENTURY != 0;
    let month = bcd_decode(regs[5] & 0x1F)?;
    let year_lo = bcd_decode(regs[6])?;
    let year = if century {
        1900 + u16::from(year_lo)
    } else {
        2000 + u16::from(year_lo)
    };
    let time = DateTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    };
    time.validate()?;
    Ok((time, vl))
}

/// Read time and VL status from a HYM8563 over a combined I2C transaction.
pub fn hym8563_read_time<M: Mmio32>(i2c: &RkI2c<M>) -> Result<(DateTime, bool)> {
    let mut regs = [0u8; 7];
    i2c.write_read(HYM8563_ADDR, &[HYM8563_REG_SECONDS], &mut regs)?;
    decode_regs(&regs)
}

/// Write a HYM8563 time starting at the seconds register.
pub fn hym8563_set_time<M: Mmio32>(i2c: &RkI2c<M>, time: &DateTime) -> Result<()> {
    let regs = encode_regs(time)?;
    let mut buf = [0u8; 8];
    buf[0] = HYM8563_REG_SECONDS;
    buf[1..].copy_from_slice(&regs);
    i2c.write(HYM8563_ADDR, &buf)
}
