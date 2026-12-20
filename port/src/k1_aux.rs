//! SpacemiT K1 auxiliary drivers: I2C PIO master, ONIE TLV MAC EEPROM, and PMIC helper.

use alloc::string::String;

use crate::Result;

pub const I2C2_BASE: usize = 0xD401_2000;
pub const I2C8_BASE: usize = 0xD401_D800;
pub const EEPROM_I2C_ADDR: u8 = 0x50;
pub const PMIC_I2C_ADDR: u8 = 0x41;

// K1 I2C register offsets (i2c-k1.c).
pub const REG_ICR: usize = 0x00;
pub const REG_ISR: usize = 0x04;
pub const REG_IDBR: usize = 0x0C;
pub const REG_ILCR: usize = 0x10;
pub const REG_IWCR: usize = 0x14;
pub const REG_IRCR: usize = 0x18;
pub const REG_IBMR: usize = 0x1C;

// ICR control bits.
pub const ICR_START: u32 = 1 << 0;
pub const ICR_STOP: u32 = 1 << 1;
pub const ICR_ACKNAK: u32 = 1 << 2;
pub const ICR_TB: u32 = 1 << 3;
pub const ICR_MA: u32 = 1 << 4;
pub const ICR_SCLE: u32 = 1 << 5;
pub const ICR_IUE: u32 = 1 << 6;
pub const ICR_GCD: u32 = 1 << 7;
pub const ICR_UR: u32 = 1 << 10;
pub const ICR_RSTREQ: u32 = 1 << 11;

// ISR status bits.
pub const ISR_ACKNAK: u32 = 1 << 1;
pub const ISR_RWM: u32 = 1 << 5;
pub const ISR_UB: u32 = 1 << 15;
pub const ISR_IBB: u32 = 1 << 16;
pub const ISR_ALD: u32 = 1 << 18;
pub const ISR_ITE: u32 = 1 << 19;
pub const ISR_IRF: u32 = 1 << 20;
pub const ISR_BED: u32 = 1 << 22;
pub const ISR_MSD: u32 = 1 << 26;
pub const ISR_RXOV: u32 = 1 << 31;

pub const IRCR_SDA_GLITCH_NOFIX: u32 = 1 << 7;
pub const IBMR_SDA: u32 = 1 << 0;
pub const IBMR_SCL: u32 = 1 << 1;

pub const ILCR_SLV_SHIFT: u32 = 0;
pub const ILCR_SLV_MASK: u32 = 0x1FF;
pub const ILCR_FLV_SHIFT: u32 = 9;
pub const ILCR_FLV_MASK: u32 = 0x1FF << ILCR_FLV_SHIFT;
pub const IWCR_INIT: u32 = 10 | (1 << 5) | (5 << 10);

// ONIE TLV EEPROM layout (atmel,24c02, 256 bytes).
pub const ONIE_TLV_MAGIC: &[u8; 8] = b"TlvInfo\0";
pub const ONIE_TLV_VERSION: u8 = 0x01;
pub const ONIE_TLV_TYPE_PRODUCT_NAME: u8 = 0x21;
pub const ONIE_TLV_TYPE_MAC_BASE: u8 = 0x24;
pub const ONIE_TLV_TYPE_NUM_MACS: u8 = 0x2A;
pub const ONIE_TLV_TYPE_CRC32: u8 = 0xFE;
pub const ONIE_MIN_LEN: usize = 8 + 3 + 6;

const ISR_ERR: u32 = ISR_BED | ISR_ALD | ISR_RXOV;
const ISR_BUSY: u32 = ISR_UB | ISR_IBB;
const POLL_LIMIT: usize = 10_000;
const I2C_BASE_BITS: u32 = ICR_IUE | ICR_SCLE;

pub trait Mmio32 {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

fn standard_divider_raw(fclk_hz: u32, scl_hz: u32) -> Result<u16> {
    if fclk_hz == 0 || scl_hz == 0 {
        return Err("i2c invalid clock");
    }
    let ratio = u64::from(fclk_hz) / u64::from(scl_hz);
    if ratio < 8 {
        return Err("i2c clock ratio too small");
    }
    let div = (ratio - 8) / 2;
    if div > u64::from(ILCR_SLV_MASK) {
        return Err("i2c divider overflow");
    }
    Ok(div as u16)
}

fn fast_divider_raw(fclk_hz: u32, scl_hz: u32) -> Result<u16> {
    if fclk_hz == 0 || scl_hz == 0 {
        return Err("i2c invalid clock");
    }
    let ratio = u64::from(fclk_hz) / u64::from(scl_hz);
    if ratio < 10 {
        return Err("i2c clock ratio too small");
    }
    let div = (ratio - 10) / 2;
    if div > u64::from(ILCR_SLV_MASK) {
        return Err("i2c divider overflow");
    }
    Ok(div as u16)
}

pub fn standard_divider(fclk_hz: u32, scl_hz: u32) -> Result<u16> {
    standard_divider_raw(fclk_hz, scl_hz)
}

pub fn fast_divider(fclk_hz: u32, scl_hz: u32) -> Result<u16> {
    fast_divider_raw(fclk_hz, scl_hz)
}

pub fn compute_ilcr(fclk_hz: u32, scl_hz: u32) -> Result<u32> {
    if scl_hz == 0 || fclk_hz == 0 {
        return Err("i2c invalid clock");
    }
    if scl_hz <= 100_000 {
        let slv = u32::from(standard_divider_raw(fclk_hz, scl_hz)?);
        Ok((slv << ILCR_SLV_SHIFT) & ILCR_SLV_MASK)
    } else if scl_hz <= 400_000 {
        let flv = u32::from(fast_divider_raw(fclk_hz, scl_hz)?);
        Ok((flv << ILCR_FLV_SHIFT) & ILCR_FLV_MASK)
    } else {
        Err("i2c scl out of range")
    }
}

pub struct K1I2c<'a, M: Mmio32> {
    mmio: &'a M,
}

impl<'a, M: Mmio32> K1I2c<'a, M> {
    pub const fn new(mmio: &'a M) -> Self {
        Self { mmio }
    }

    fn validate_addr(addr7: u8) -> Result<()> {
        if addr7 > 0x7F {
            return Err("i2c addr out of range");
        }
        Ok(())
    }

    fn check_error_bits(isr: u32, check_nak: bool) -> Result<()> {
        if isr & ISR_ERR != 0 {
            return Err("i2c bus error");
        }
        if check_nak && isr & ISR_ACKNAK != 0 {
            return Err("i2c nak");
        }
        Ok(())
    }

    pub fn wait_idle(&self) -> Result<()> {
        for _ in 0..POLL_LIMIT {
            let isr = self.mmio.read32(REG_ISR);
            if isr & ISR_BUSY == 0 {
                return Ok(());
            }
        }
        Err("i2c bus busy timeout")
    }

    fn reset_unit(&self) {
        self.mmio.write32(REG_ICR, ICR_UR);
        self.mmio.write32(REG_ICR, 0);
    }

    pub fn init(&self, fclk_hz: u32, scl_hz: u32) -> Result<()> {
        let ilcr = compute_ilcr(fclk_hz, scl_hz)?;
        self.reset_unit();
        let ircr = self.mmio.read32(REG_IRCR) | IRCR_SDA_GLITCH_NOFIX;
        self.mmio.write32(REG_IRCR, ircr);
        self.mmio.write32(REG_IWCR, IWCR_INIT);
        self.mmio.write32(REG_ILCR, ilcr);
        self.mmio.write32(REG_ICR, I2C_BASE_BITS);
        self.wait_idle()
    }

    pub fn recover_bus(&self) -> Result<()> {
        let ilcr = self.mmio.read32(REG_ILCR);
        let iwcr = self.mmio.read32(REG_IWCR);
        let ircr = self.mmio.read32(REG_IRCR);
        self.mmio.write32(REG_ICR, 0);
        self.mmio.write32(REG_IRCR, ircr & !IRCR_SDA_GLITCH_NOFIX);
        for _ in 0..9 {
            self.mmio.write32(REG_IBMR, IBMR_SDA);
            self.mmio.write32(REG_IBMR, IBMR_SDA | IBMR_SCL);
        }
        self.mmio.write32(REG_IBMR, 0);
        self.mmio.write32(REG_IBMR, IBMR_SCL);
        self.mmio.write32(REG_IBMR, IBMR_SDA | IBMR_SCL);
        self.mmio.write32(REG_ICR, ICR_RSTREQ);
        self.mmio.write32(REG_ICR, 0);
        self.mmio.write32(REG_ILCR, ilcr);
        self.mmio.write32(REG_IWCR, iwcr);
        self.mmio.write32(REG_IRCR, ircr | IRCR_SDA_GLITCH_NOFIX);
        self.mmio.write32(REG_ICR, I2C_BASE_BITS);
        self.wait_idle()
    }

    fn wait_ite(&self, check_nak: bool) -> Result<()> {
        for _ in 0..POLL_LIMIT {
            let isr = self.mmio.read32(REG_ISR);
            Self::check_error_bits(isr, check_nak)?;
            if isr & ISR_ITE != 0 {
                return Ok(());
            }
        }
        Err("i2c timeout")
    }

    fn wait_irf(&self) -> Result<()> {
        for _ in 0..POLL_LIMIT {
            let isr = self.mmio.read32(REG_ISR);
            Self::check_error_bits(isr, false)?;
            if isr & ISR_IRF != 0 {
                return Ok(());
            }
        }
        Err("i2c timeout")
    }

    fn start(&self, addr7: u8, read: bool) -> Result<()> {
        let addr = (u32::from(addr7) << 1) | u32::from(read);
        self.mmio.write32(REG_IDBR, addr);
        self.mmio.write32(REG_ICR, I2C_BASE_BITS | ICR_START | ICR_TB);
        self.wait_ite(true)
    }

    fn stop(&self) -> Result<()> {
        self.mmio.write32(REG_ICR, I2C_BASE_BITS | ICR_STOP | ICR_TB);
        for _ in 0..POLL_LIMIT {
            let isr = self.mmio.read32(REG_ISR);
            Self::check_error_bits(isr, false)?;
            if isr & ISR_MSD != 0 {
                return Ok(());
            }
        }
        Err("i2c stop timeout")
    }

    pub fn write_bytes(&self, addr7: u8, data: &[u8]) -> Result<()> {
        Self::validate_addr(addr7)?;
        self.wait_idle()?;
        self.start(addr7, false)?;
        for &b in data {
            self.mmio.write32(REG_IDBR, u32::from(b));
            self.mmio.write32(REG_ICR, I2C_BASE_BITS | ICR_TB);
            self.wait_ite(true)?;
        }
        self.stop()
    }

    pub fn write_reg(&self, addr7: u8, reg: u8, val: u8) -> Result<()> {
        self.write_bytes(addr7, &[reg, val])
    }

    pub fn read_reg_bytes(&self, addr7: u8, reg: u8, buf: &mut [u8]) -> Result<()> {
        Self::validate_addr(addr7)?;
        self.wait_idle()?;
        self.start(addr7, false)?;
        self.mmio.write32(REG_IDBR, u32::from(reg));
        self.mmio.write32(REG_ICR, I2C_BASE_BITS | ICR_TB);
        self.wait_ite(true)?;
        self.start(addr7, true)?;
        let last = buf.len().saturating_sub(1);
        for (i, slot) in buf.iter_mut().enumerate() {
            let mut icr = I2C_BASE_BITS | ICR_TB;
            if i == last {
                icr |= ICR_ACKNAK;
            }
            self.mmio.write32(REG_ICR, icr);
            self.wait_irf()?;
            *slot = (self.mmio.read32(REG_IDBR) & 0xFF) as u8;
        }
        self.stop()
    }

    pub fn read_reg(&self, addr7: u8, reg: u8) -> Result<u8> {
        let mut buf = [0u8; 1];
        self.read_reg_bytes(addr7, reg, &mut buf)?;
        Ok(buf[0])
    }

    pub fn read_eeprom(&self, buf: &mut [u8]) -> Result<()> {
        self.read_reg_bytes(EEPROM_I2C_ADDR, 0, buf)
    }
}

pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnieTlv {
    pub base_mac: [u8; 6],
    pub num_macs: u16,
    pub product_name: Option<String>,
}

impl OnieTlv {
    /// Parses an ONIE TLV image. Total Length covers version+length+TLVs
    /// (excluding magic and the trailing 6-byte CRC TLV); CRC-32 covers
    /// magic through the last non-CRC TLV. Trailing EEPROM padding is ignored.
    pub fn parse(buf: &[u8]) -> Result<Self> {
        if buf.len() < ONIE_MIN_LEN {
            return Err("tlv truncated");
        }
        if &buf[..8] != ONIE_TLV_MAGIC {
            return Err("tlv bad magic");
        }
        if buf[8] != ONIE_TLV_VERSION {
            return Err("tlv bad version");
        }
        let total_len = usize::from(u16::from_be_bytes([buf[9], buf[10]]));
        if total_len < 3 {
            return Err("tlv bad length");
        }
        let end = 8 + total_len;
        if buf.len() < end + 6 {
            return Err("tlv truncated");
        }
        if buf[end] != ONIE_TLV_TYPE_CRC32 || buf[end + 1] != 4 {
            return Err("tlv missing crc");
        }
        let stored = u32::from_be_bytes([buf[end + 2], buf[end + 3], buf[end + 4], buf[end + 5]]);
        if crc32_ieee(&buf[..end]) != stored {
            return Err("tlv crc mismatch");
        }
        let mut base_mac = None;
        let mut num_macs = None;
        let mut product_name = None;
        let mut pos = 11;
        while pos < end {
            if pos + 2 > end {
                return Err("tlv truncated");
            }
            let ty = buf[pos];
            let len = usize::from(buf[pos + 1]);
            pos += 2;
            let next = pos + len;
            if next > end {
                return Err("tlv overrun");
            }
            let value = &buf[pos..next];
            match ty {
                ONIE_TLV_TYPE_MAC_BASE => {
                    if base_mac.is_some() {
                        return Err("tlv duplicate mac");
                    }
                    if len != 6 {
                        return Err("tlv bad mac len");
                    }
                    let mut mac = [0u8; 6];
                    mac.copy_from_slice(value);
                    base_mac = Some(mac);
                }
                ONIE_TLV_TYPE_NUM_MACS => {
                    if num_macs.is_some() {
                        return Err("tlv duplicate num_macs");
                    }
                    if len != 2 {
                        return Err("tlv bad num_macs len");
                    }
                    let n = u16::from_be_bytes([value[0], value[1]]);
                    if n == 0 {
                        return Err("tlv num_macs zero");
                    }
                    num_macs = Some(n);
                }
                ONIE_TLV_TYPE_PRODUCT_NAME => {
                    if product_name.is_some() {
                        return Err("tlv duplicate product");
                    }
                    product_name = Some(String::from_utf8_lossy(value).into_owned());
                }
                ONIE_TLV_TYPE_CRC32 => return Err("tlv duplicate crc"),
                _ => {}
            }
            pos = next;
        }
        let base_mac = base_mac.ok_or("tlv missing mac")?;
        let num_macs = num_macs.ok_or("tlv missing num_macs")?;
        Ok(Self { base_mac, num_macs, product_name })
    }

    pub fn derive_mac(&self, index: u16) -> Result<[u8; 6]> {
        if index >= self.num_macs {
            return Err("mac index out of range");
        }
        let nic = (u32::from(self.base_mac[3]) << 16)
            | (u32::from(self.base_mac[4]) << 8)
            | u32::from(self.base_mac[5]);
        let next = (nic + u32::from(index)) & 0x00FF_FFFF;
        Ok([
            self.base_mac[0],
            self.base_mac[1],
            self.base_mac[2],
            (next >> 16) as u8,
            (next >> 8) as u8,
            next as u8,
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PmicReg(pub u8);

impl PmicReg {
    pub const fn new(addr: u8) -> Self {
        Self(addr)
    }
}

pub struct K1Pmic<'a, M: Mmio32> {
    i2c: K1I2c<'a, M>,
}

impl<'a, M: Mmio32> K1Pmic<'a, M> {
    pub const fn new(i2c: K1I2c<'a, M>) -> Self {
        Self { i2c }
    }

    pub fn i2c(&self) -> &K1I2c<'a, M> {
        &self.i2c
    }

    pub fn read_reg(&self, reg: PmicReg) -> Result<u8> {
        self.i2c.read_reg(PMIC_I2C_ADDR, reg.0)
    }

    pub fn write_reg(&self, reg: PmicReg, val: u8) -> Result<()> {
        self.i2c.write_reg(PMIC_I2C_ADDR, reg.0, val)
    }

    pub fn update_bits(&self, reg: PmicReg, mask: u8, val: u8) -> Result<()> {
        let old = self.read_reg(reg)?;
        let new = (old & !mask) | (val & mask);
        self.write_reg(reg, new)
    }

    pub fn power_ctrl(&self, reg: PmicReg, enable_mask: u8, enable: bool) -> Result<()> {
        self.update_bits(reg, enable_mask, if enable { enable_mask } else { 0 })
    }

    pub fn set_power(&self, reg: PmicReg, enable_mask: u8, on: bool) -> Result<()> {
        self.power_ctrl(reg, enable_mask, on)
    }
}
