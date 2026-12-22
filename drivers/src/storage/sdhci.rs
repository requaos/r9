//! Standard SDHCI + SDIO 3.0 controller core with width-typed MMIO seams.

use port::Result;

pub const REG_SDMA_ADDR: usize = 0x00;
pub const REG_BLOCK_SIZE: usize = 0x04;
pub const REG_BLOCK_COUNT: usize = 0x06;
pub const REG_ARGUMENT: usize = 0x08;
pub const REG_TRANSFER_MODE: usize = 0x0C;
pub const REG_COMMAND: usize = 0x0E;
pub const REG_RESPONSE0: usize = 0x10;
pub const REG_RESPONSE1: usize = 0x14;
pub const REG_RESPONSE2: usize = 0x18;
pub const REG_RESPONSE3: usize = 0x1C;
pub const REG_BUFFER_DATA_PORT: usize = 0x20;
pub const REG_PRESENT_STATE: usize = 0x24;
pub const REG_HOST_CONTROL1: usize = 0x28;
pub const REG_POWER_CONTROL: usize = 0x29;
pub const REG_CLOCK_CONTROL: usize = 0x2C;
pub const REG_TIMEOUT_CONTROL: usize = 0x2E;
pub const REG_SW_RESET: usize = 0x2F;
pub const REG_NORMAL_INT_STAT: usize = 0x30;
pub const REG_ERROR_INT_STAT: usize = 0x32;
pub const REG_NORMAL_INT_STAT_ENABLE: usize = 0x34;
pub const REG_ERROR_INT_STAT_ENABLE: usize = 0x36;
pub const REG_NORMAL_INT_SIGNAL_ENABLE: usize = 0x38;
pub const REG_ERROR_INT_SIGNAL_ENABLE: usize = 0x3A;
pub const REG_HOST_CONTROL2: usize = 0x3E;
pub const REG_CAPABILITIES0: usize = 0x40;
pub const REG_CAPABILITIES1: usize = 0x44;
pub const REG_HOST_VERSION: usize = 0xFE;

pub const PRESENT_CMD_INHIBIT: u32 = 1 << 0;
pub const PRESENT_DAT_INHIBIT: u32 = 1 << 1;
pub const PRESENT_DAT_LINE_ACTIVE: u32 = 1 << 2;
pub const PRESENT_WRITE_XFER_ACTIVE: u32 = 1 << 8;
pub const PRESENT_READ_XFER_ACTIVE: u32 = 1 << 9;
pub const PRESENT_BUF_WRITE_ENABLE: u32 = 1 << 10;
pub const PRESENT_BUF_READ_ENABLE: u32 = 1 << 11;
pub const PRESENT_CARD_INSERTED: u32 = 1 << 16;
pub const PRESENT_CARD_STABLE: u32 = 1 << 17;

pub const COMMAND_RESPONSE_MASK: u16 = 0x0003;
pub const COMMAND_CRC_CHECK: u16 = 0x0008;
pub const COMMAND_INDEX_CHECK: u16 = 0x0010;
pub const COMMAND_DATA_PRESENT: u16 = 0x0020;
pub const COMMAND_TYPE_MASK: u16 = 0x00C0;
pub const COMMAND_INDEX_SHIFT: u16 = 8;

pub const TRANSFER_MODE_DMA: u16 = 0x0001;
pub const TRANSFER_MODE_BLOCK_COUNT_ENABLE: u16 = 0x0002;
pub const TRANSFER_MODE_AUTO_CMD12: u16 = 0x0004;
pub const TRANSFER_MODE_AUTO_CMD23: u16 = 0x0008;
pub const TRANSFER_MODE_READ: u16 = 0x0010;
pub const TRANSFER_MODE_MULTI: u16 = 0x0020;

pub const BLOCK_SIZE_MASK: u16 = 0x0FFF;
pub const BLOCK_SIZE_SDMA_BOUNDARY_MASK: u16 = 0x7000;

pub const CLOCK_INT_ENABLE: u16 = 0x0001;
pub const CLOCK_INT_STABLE: u16 = 0x0002;
pub const CLOCK_SD_CLOCK_ENABLE: u16 = 0x0004;
pub const CLOCK_DIVIDER_HIGH_MASK: u16 = 0x0003 << 6;
pub const CLOCK_DIVIDER_LOW_MASK: u16 = 0x00FF << 8;
pub const CLOCK_DIVIDER_MASK: u16 = CLOCK_DIVIDER_HIGH_MASK | CLOCK_DIVIDER_LOW_MASK;
pub const CLOCK_DIVIDER_MAX: u16 = 0x03FF;

pub const POWER_ON: u8 = 0x01;
pub const POWER_VOLTAGE_MASK: u8 = 0x0E;
pub const POWER_VOLTAGE_3V3: u8 = 0x0E;
pub const POWER_VOLTAGE_3V0: u8 = 0x0C;
pub const POWER_VOLTAGE_1V8: u8 = 0x0A;

pub const HOST_CONTROL1_LED: u8 = 0x01;
pub const HOST_CONTROL1_4BIT: u8 = 0x02;
pub const HOST_CONTROL1_HIGH_SPEED: u8 = 0x04;
pub const HOST_CONTROL1_DMA_MASK: u8 = 0x18;
pub const HOST_CONTROL1_8BIT: u8 = 0x20;

pub const HOST_CONTROL2_UHS_MODE_MASK: u16 = 0x0007;
pub const HOST_CONTROL2_1V8: u16 = 0x0008;
pub const HOST_CONTROL2_DRIVER_STRENGTH_MASK: u16 = 0x0030;
pub const HOST_CONTROL2_EXECUTE_TUNING: u16 = 0x0040;
pub const HOST_CONTROL2_TUNED_CLOCK: u16 = 0x0080;
pub const HOST_CONTROL2_PRESET_ENABLE: u16 = 0x8000;

pub const SW_RESET_ALL: u8 = 0x01;
pub const SW_RESET_CMD: u8 = 0x02;
pub const SW_RESET_DAT: u8 = 0x04;

pub const NORMAL_INT_CMD_COMPLETE: u16 = 1 << 0;
pub const NORMAL_INT_XFER_COMPLETE: u16 = 1 << 1;
pub const NORMAL_INT_BLOCK_GAP: u16 = 1 << 2;
pub const NORMAL_INT_DMA: u16 = 1 << 3;
pub const NORMAL_INT_BUF_WRITE_READY: u16 = 1 << 4;
pub const NORMAL_INT_BUF_READ_READY: u16 = 1 << 5;
pub const NORMAL_INT_CARD_INSERTION: u16 = 1 << 6;
pub const NORMAL_INT_CARD_REMOVAL: u16 = 1 << 7;
pub const NORMAL_INT_CARD_INT: u16 = 1 << 8;
pub const NORMAL_INT_RETUNING: u16 = 1 << 12;
pub const NORMAL_INT_ERROR: u16 = 1 << 15;

pub const ERROR_INT_CMD_TIMEOUT: u16 = 1 << 0;
pub const ERROR_INT_CMD_CRC: u16 = 1 << 1;
pub const ERROR_INT_CMD_END_BIT: u16 = 1 << 2;
pub const ERROR_INT_CMD_INDEX: u16 = 1 << 3;
pub const ERROR_INT_DATA_TIMEOUT: u16 = 1 << 4;
pub const ERROR_INT_DATA_CRC: u16 = 1 << 5;
pub const ERROR_INT_DATA_END_BIT: u16 = 1 << 6;
pub const ERROR_INT_CURRENT_LIMIT: u16 = 1 << 7;
pub const ERROR_INT_AUTO_CMD: u16 = 1 << 8;
pub const ERROR_INT_ADMA: u16 = 1 << 9;
pub const ERROR_INT_TUNING: u16 = 1 << 10;

pub const CAP0_TIMEOUT_CLK_MASK: u32 = 0x3F;
pub const CAP0_TIMEOUT_CLK_UNIT: u32 = 1 << 7;
pub const CAP0_BASE_CLK_MASK: u32 = 0xFF << 8;
pub const CAP0_BASE_CLK_SHIFT: u32 = 8;
pub const CAP0_MAX_BLOCK_MASK: u32 = 0x3 << 16;
pub const CAP0_MAX_BLOCK_SHIFT: u32 = 16;
pub const CAP0_8BIT_SUPPORT: u32 = 1 << 18;
pub const CAP0_ADMA2_SUPPORT: u32 = 1 << 19;
pub const CAP0_ADMA1_SUPPORT: u32 = 1 << 20;
pub const CAP0_HIGH_SPEED_SUPPORT: u32 = 1 << 21;
pub const CAP0_SDMA_SUPPORT: u32 = 1 << 22;
pub const CAP0_SUSPEND_SUPPORT: u32 = 1 << 23;
pub const CAP0_VDD_3V3_SUPPORT: u32 = 1 << 24;
pub const CAP0_VDD_3V0_SUPPORT: u32 = 1 << 25;
pub const CAP0_VDD_1V8_SUPPORT: u32 = 1 << 26;
pub const CAP0_64BIT_SUPPORT: u32 = 1 << 27;

pub const CAP1_SDR50_SUPPORT: u32 = 1 << 0;
pub const CAP1_SDR104_SUPPORT: u32 = 1 << 1;
pub const CAP1_DDR50_SUPPORT: u32 = 1 << 2;
pub const CAP1_DRIVER_TYPE_A: u32 = 1 << 4;
pub const CAP1_DRIVER_TYPE_C: u32 = 1 << 5;
pub const CAP1_DRIVER_TYPE_D: u32 = 1 << 6;
pub const CAP1_RETUNING_COUNT_MASK: u32 = 0xF << 8;
pub const CAP1_RETUNING_COUNT_SHIFT: u32 = 8;
pub const CAP1_USE_SDR50_TUNING: u32 = 1 << 13;
pub const CAP1_RETUNING_MODE_MASK: u32 = 0x3 << 14;
pub const CAP1_RETUNING_MODE_SHIFT: u32 = 14;
pub const CAP1_CLOCK_MULTIPLIER_MASK: u32 = 0xFF << 16;
pub const CAP1_CLOCK_MULTIPLIER_SHIFT: u32 = 16;

pub const OCR_VOLTAGE_27_36: u32 = 0x00FF_8000;
pub const OCR_S18R: u32 = 1 << 24;
pub const OCR_HCS: u32 = 1 << 30;
pub const OCR_BUSY: u32 = 1 << 31;

pub const SDIO_R5_OUT_OF_RANGE: u32 = 1 << 8;
pub const SDIO_R5_FUNCTION_NUMBER: u32 = 1 << 9;
pub const SDIO_R5_ERROR: u32 = 1 << 11;
pub const SDIO_RW_WRITE: u32 = 1 << 31;
pub const SDIO_CMD52_RAW: u32 = 1 << 27;
pub const SDIO_CMD53_BLOCK_MODE: u32 = 1 << 27;
pub const SDIO_CMD53_INCREMENT: u32 = 1 << 26;

pub const DMA_ADDR_LIMIT: u64 = 1 << 32;
pub const DEFAULT_POLL_LIMIT: usize = 100_000;

/// Width-typed MMIO accessor; 16-bit registers must never be touched with 32-bit ops.
pub trait SdhciRegs {
    fn read8(&self, off: usize) -> u8;
    fn write8(&self, off: usize, val: u8);
    fn read16(&self, off: usize) -> u16;
    fn write16(&self, off: usize, val: u16);
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DmaDirection {
    ToCard,
    FromCard,
}

/// Optional SDMA seam; `prepare_dma` returns the controller-visible DMA address.
pub trait SdhciDma {
    fn prepare_dma(&self, buf: &[u8], dir: DmaDirection) -> Result<u64>;
    fn sync_for_device(&self, buf: &mut [u8], dma_addr: u64, dir: DmaDirection);
    fn sync_for_cpu(&self, buf: &mut [u8], dma_addr: u64, dir: DmaDirection);
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoDma;

impl SdhciDma for NoDma {
    fn prepare_dma(&self, _buf: &[u8], _dir: DmaDirection) -> Result<u64> {
        Err("sdhci dma unavailable")
    }

    fn sync_for_device(&self, _buf: &mut [u8], _dma_addr: u64, _dir: DmaDirection) {}

    fn sync_for_cpu(&self, _buf: &mut [u8], _dma_addr: u64, _dir: DmaDirection) {}
}

/// SDHCI response encoding selected in the 16-bit COMMAND register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseType {
    None,
    R1,
    R1b,
    R2,
    R3,
    R4,
    R5,
    R6,
    R7,
}

impl ResponseType {
    pub const fn bits(self) -> u16 {
        match self {
            Self::None => 0,
            Self::R2 => 1,
            Self::R1 | Self::R3 | Self::R4 | Self::R5 | Self::R6 | Self::R7 => 2,
            Self::R1b => 3,
        }
    }

    pub const fn has_crc(self) -> bool {
        !matches!(self, Self::None | Self::R3 | Self::R4)
    }

    pub const fn has_index(self) -> bool {
        matches!(self, Self::R1 | Self::R1b | Self::R5 | Self::R6 | Self::R7)
    }
}

/// Command register fields; CRC/index checks default from the response type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Command {
    pub index: u8,
    pub argument: u32,
    pub response: ResponseType,
    pub crc_check: bool,
    pub index_check: bool,
    pub data_present: bool,
}

impl Command {
    pub const fn new(index: u8, argument: u32, response: ResponseType) -> Self {
        Self {
            index,
            argument,
            response,
            crc_check: response.has_crc(),
            index_check: response.has_index(),
            data_present: false,
        }
    }

    pub const fn with_data(mut self, present: bool) -> Self {
        self.data_present = present;
        self
    }

    pub const fn command_word(&self) -> u16 {
        let mut word = (self.index as u16) << COMMAND_INDEX_SHIFT;
        word |= self.response.bits() & COMMAND_RESPONSE_MASK;
        if self.crc_check {
            word |= COMMAND_CRC_CHECK;
        }
        if self.index_check {
            word |= COMMAND_INDEX_CHECK;
        }
        if self.data_present {
            word |= COMMAND_DATA_PRESENT;
        }
        word
    }
}

/// Raw response words as stored in RESPONSE0..RESPONSE3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Response {
    raw: [u32; 4],
}

impl Response {
    pub const fn from_words(raw: [u32; 4]) -> Self {
        Self { raw }
    }

    pub const fn raw(&self) -> [u32; 4] {
        self.raw
    }

    pub const fn word0(&self) -> u32 {
        self.raw[0]
    }

    pub const fn word(&self, index: usize) -> u32 {
        self.raw[index]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusVoltage {
    V3_3,
    V3_0,
    V1_8,
}

impl BusVoltage {
    pub const fn bits(self) -> u8 {
        match self {
            Self::V3_3 => POWER_VOLTAGE_3V3,
            Self::V3_0 => POWER_VOLTAGE_3V0,
            Self::V1_8 => POWER_VOLTAGE_1V8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BusWidth {
    Bits1,
    Bits4,
    Bits8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UhsMode {
    Sdr12,
    Sdr25,
    Sdr50,
    Sdr104,
    Ddr50,
    Hs400,
}

impl UhsMode {
    pub const fn bits(self) -> u16 {
        match self {
            Self::Sdr12 => 0,
            Self::Sdr25 => 1,
            Self::Sdr50 => 2,
            Self::Sdr104 => 3,
            Self::Ddr50 => 4,
            Self::Hs400 => 5,
        }
    }
}

/// Parsed CAP0/CAP1 controller capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdhciCaps {
    pub timeout_clock_hz: u32,
    pub base_clock_hz: u32,
    pub max_block_len: usize,
    pub supports_8bit: bool,
    pub supports_adma2: bool,
    pub supports_adma1: bool,
    pub supports_high_speed: bool,
    pub supports_sdma: bool,
    pub supports_suspend: bool,
    pub supports_3v3: bool,
    pub supports_3v0: bool,
    pub supports_1v8: bool,
    pub supports_64bit: bool,
    pub supports_sdr50: bool,
    pub supports_sdr104: bool,
    pub supports_ddr50: bool,
    pub supports_driver_type_a: bool,
    pub supports_driver_type_c: bool,
    pub supports_driver_type_d: bool,
    pub retuning_count: u8,
    pub use_sdr50_tuning: bool,
    pub retuning_mode: u8,
    pub clock_multiplier: u8,
}

impl SdhciCaps {
    pub fn from_raw(cap0: u32, cap1: u32) -> Self {
        let timeout_freq = cap0 & CAP0_TIMEOUT_CLK_MASK;
        let timeout_clock_hz = if cap0 & CAP0_TIMEOUT_CLK_UNIT != 0 {
            timeout_freq * 1_000_000
        } else {
            timeout_freq * 1_000
        };
        let base_clock_mhz = (cap0 & CAP0_BASE_CLK_MASK) >> CAP0_BASE_CLK_SHIFT;
        let max_block_len = match (cap0 & CAP0_MAX_BLOCK_MASK) >> CAP0_MAX_BLOCK_SHIFT {
            0 => 512,
            1 => 1024,
            2 => 2048,
            _ => 512,
        };
        Self {
            timeout_clock_hz,
            base_clock_hz: base_clock_mhz * 1_000_000,
            max_block_len,
            supports_8bit: cap0 & CAP0_8BIT_SUPPORT != 0,
            supports_adma2: cap0 & CAP0_ADMA2_SUPPORT != 0,
            supports_adma1: cap0 & CAP0_ADMA1_SUPPORT != 0,
            supports_high_speed: cap0 & CAP0_HIGH_SPEED_SUPPORT != 0,
            supports_sdma: cap0 & CAP0_SDMA_SUPPORT != 0,
            supports_suspend: cap0 & CAP0_SUSPEND_SUPPORT != 0,
            supports_3v3: cap0 & CAP0_VDD_3V3_SUPPORT != 0,
            supports_3v0: cap0 & CAP0_VDD_3V0_SUPPORT != 0,
            supports_1v8: cap0 & CAP0_VDD_1V8_SUPPORT != 0,
            supports_64bit: cap0 & CAP0_64BIT_SUPPORT != 0,
            supports_sdr50: cap1 & CAP1_SDR50_SUPPORT != 0,
            supports_sdr104: cap1 & CAP1_SDR104_SUPPORT != 0,
            supports_ddr50: cap1 & CAP1_DDR50_SUPPORT != 0,
            supports_driver_type_a: cap1 & CAP1_DRIVER_TYPE_A != 0,
            supports_driver_type_c: cap1 & CAP1_DRIVER_TYPE_C != 0,
            supports_driver_type_d: cap1 & CAP1_DRIVER_TYPE_D != 0,
            retuning_count: ((cap1 & CAP1_RETUNING_COUNT_MASK) >> CAP1_RETUNING_COUNT_SHIFT) as u8,
            use_sdr50_tuning: cap1 & CAP1_USE_SDR50_TUNING != 0,
            retuning_mode: ((cap1 & CAP1_RETUNING_MODE_MASK) >> CAP1_RETUNING_MODE_SHIFT) as u8,
            clock_multiplier: ((cap1 & CAP1_CLOCK_MULTIPLIER_MASK) >> CAP1_CLOCK_MULTIPLIER_SHIFT)
                as u8,
        }
    }
}

/// CMD53 (`IO_RW_EXTENDED`) request; byte mode ignores `block_len`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdioRwExtended {
    pub write: bool,
    pub func: u8,
    pub addr: u32,
    pub block_mode: bool,
    pub increment: bool,
    pub block_len: usize,
}

#[derive(Debug, Clone, Copy)]
struct TransferSpec {
    block_len: usize,
    block_count: u16,
    multi: bool,
    from_card: bool,
    send_stop: bool,
}

pub const fn clock_divider_bits(divider: u16) -> u16 {
    ((divider & 0x00FF) << 8) | (((divider >> 8) & 0x03) << 6)
}

fn map_error(error_bits: u16) -> &'static str {
    if error_bits & (ERROR_INT_CMD_TIMEOUT | ERROR_INT_DATA_TIMEOUT) != 0 {
        "sdhci timeout"
    } else if error_bits & (ERROR_INT_CMD_CRC | ERROR_INT_DATA_CRC) != 0 {
        "sdhci crc error"
    } else {
        "sdhci error"
    }
}

fn validate_dma_address(addr: u64, len: usize) -> Result<u32> {
    if addr >= DMA_ADDR_LIMIT {
        return Err("sdhci dma address exceeds 32-bit");
    }
    let end = addr.checked_add(len as u64).ok_or("sdhci dma address overflow")?;
    if end > DMA_ADDR_LIMIT {
        return Err("sdhci dma address exceeds 32-bit");
    }
    Ok(addr as u32)
}

fn transfer_mode(use_dma: bool, from_card: bool, multi: bool) -> u16 {
    let mut mode = 0;
    if use_dma {
        mode |= TRANSFER_MODE_DMA;
    }
    if multi {
        mode |= TRANSFER_MODE_MULTI | TRANSFER_MODE_BLOCK_COUNT_ENABLE;
    }
    if from_card {
        mode |= TRANSFER_MODE_READ;
    }
    mode
}

fn validate_sdio_func_addr(func: u8, addr: u32) -> Result<()> {
    if func > 7 {
        return Err("sdio invalid function");
    }
    if addr > 0x1FFFF {
        return Err("sdio invalid address");
    }
    Ok(())
}

fn check_sdio_r5(word: u32) -> Result<()> {
    if word & SDIO_R5_OUT_OF_RANGE != 0 {
        return Err("sdio out of range");
    }
    if word & SDIO_R5_FUNCTION_NUMBER != 0 {
        return Err("sdio invalid function");
    }
    if word & SDIO_R5_ERROR != 0 {
        return Err("sdio command error");
    }
    Ok(())
}

/// SDHCI/SDIO controller core; uses SDMA when constructed with a DMA seam, else PIO.
pub struct Sdhci<'a, R: SdhciRegs, D: SdhciDma = NoDma> {
    regs: &'a R,
    dma: Option<&'a D>,
    poll_limit: usize,
}

impl<'a, R: SdhciRegs> Sdhci<'a, R, NoDma> {
    pub fn new(regs: &'a R) -> Self {
        Self { regs, dma: None, poll_limit: DEFAULT_POLL_LIMIT }
    }
}

impl<'a, R: SdhciRegs, D: SdhciDma> Sdhci<'a, R, D> {
    pub fn with_dma(regs: &'a R, dma: &'a D) -> Self {
        Self { regs, dma: Some(dma), poll_limit: DEFAULT_POLL_LIMIT }
    }

    pub fn set_poll_limit(&mut self, limit: usize) {
        self.poll_limit = limit;
    }

    pub fn poll_limit(&self) -> usize {
        self.poll_limit
    }

    pub fn normal_int_status(&self) -> u16 {
        self.regs.read16(REG_NORMAL_INT_STAT)
    }

    pub fn error_int_status(&self) -> u16 {
        self.regs.read16(REG_ERROR_INT_STAT)
    }

    pub fn ack_normal_interrupts(&self, bits: u16) {
        self.regs.write16(REG_NORMAL_INT_STAT, bits);
    }

    pub fn ack_error_interrupts(&self, bits: u16) {
        self.regs.write16(REG_ERROR_INT_STAT, bits);
    }

    fn reset_mask(&self, mask: u8) -> Result<()> {
        self.regs.write8(REG_SW_RESET, mask);
        for _ in 0..self.poll_limit {
            if self.regs.read8(REG_SW_RESET) & mask == 0 {
                return Ok(());
            }
        }
        Err("sdhci reset timeout")
    }

    pub fn reset_all(&self) -> Result<()> {
        self.reset_mask(SW_RESET_ALL)?;
        // SW_RESET_ALL clears interrupt status enables and timeout control;
        // re-enable polling status bits (keeping signal enables off) and max data timeout.
        self.regs.write8(REG_TIMEOUT_CONTROL, 0x0E);
        self.regs.write16(REG_NORMAL_INT_STAT_ENABLE, 0x00FF);
        self.regs.write16(REG_ERROR_INT_STAT_ENABLE, 0xFFFF);
        self.regs.write16(REG_NORMAL_INT_SIGNAL_ENABLE, 0);
        self.regs.write16(REG_ERROR_INT_SIGNAL_ENABLE, 0);
        Ok(())
    }

    pub fn reset_cmd(&self) -> Result<()> {
        self.reset_mask(SW_RESET_CMD)
    }

    pub fn reset_dat(&self) -> Result<()> {
        self.reset_mask(SW_RESET_DAT)
    }

    /// Read and parse CAP0/CAP1.
    pub fn capabilities(&self) -> SdhciCaps {
        let cap0 = self.regs.read32(REG_CAPABILITIES0);
        let cap1 = self.regs.read32(REG_CAPABILITIES1);
        SdhciCaps::from_raw(cap0, cap1)
    }

    /// Program the 10-bit SDCLK divider, wait for internal clock stable, then enable SD clock.
    pub fn set_clock_divider(&self, divider: u16) -> Result<()> {
        if divider > CLOCK_DIVIDER_MAX {
            return Err("sdhci invalid clock divider");
        }
        let mut ctrl = self.regs.read16(REG_CLOCK_CONTROL);
        ctrl &= !(CLOCK_SD_CLOCK_ENABLE | CLOCK_INT_STABLE);
        self.regs.write16(REG_CLOCK_CONTROL, ctrl);
        ctrl &= !(CLOCK_DIVIDER_MASK | CLOCK_INT_STABLE);
        ctrl |= clock_divider_bits(divider) | CLOCK_INT_ENABLE;
        self.regs.write16(REG_CLOCK_CONTROL, ctrl);
        for _ in 0..self.poll_limit {
            if self.regs.read16(REG_CLOCK_CONTROL) & CLOCK_INT_STABLE != 0 {
                self.regs.write16(REG_CLOCK_CONTROL, ctrl | CLOCK_SD_CLOCK_ENABLE);
                return Ok(());
            }
        }
        Err("sdhci clock timeout")
    }

    pub fn set_bus_power(&self, voltage: BusVoltage) -> Result<()> {
        self.regs.write8(REG_POWER_CONTROL, POWER_ON | voltage.bits());
        Ok(())
    }

    pub fn power_off(&self) -> Result<()> {
        self.regs.write8(REG_POWER_CONTROL, 0);
        Ok(())
    }

    pub fn set_bus_width(&self, width: BusWidth) -> Result<()> {
        let mut ctrl = self.regs.read8(REG_HOST_CONTROL1);
        ctrl &= !(HOST_CONTROL1_4BIT | HOST_CONTROL1_8BIT);
        match width {
            BusWidth::Bits1 => {}
            BusWidth::Bits4 => ctrl |= HOST_CONTROL1_4BIT,
            BusWidth::Bits8 => ctrl |= HOST_CONTROL1_8BIT,
        }
        self.regs.write8(REG_HOST_CONTROL1, ctrl);
        Ok(())
    }

    pub fn set_high_speed(&self, enable: bool) -> Result<()> {
        let mut ctrl = self.regs.read8(REG_HOST_CONTROL1);
        if enable {
            ctrl |= HOST_CONTROL1_HIGH_SPEED;
        } else {
            ctrl &= !HOST_CONTROL1_HIGH_SPEED;
        }
        self.regs.write8(REG_HOST_CONTROL1, ctrl);
        Ok(())
    }

    /// Switch an SD card to 4-bit bus width (CMD55 + ACMD6(2)) and update HOST_CONTROL1.
    pub fn set_sd_bus_width_4bit(&self, rca: u16) -> Result<()> {
        self.app_cmd(rca)?;
        self.send_command(Command::new(6, 2, ResponseType::R1))?;
        self.set_bus_width(BusWidth::Bits4)
    }

    /// Switch an SD card to 50 MHz High-Speed mode via CMD6 (SWITCH_FUNC).
    /// Returns `Ok(true)` if the card confirmed Function 1 (High-Speed) and
    /// `HOST_CONTROL1_HIGH_SPEED` was enabled.
    pub fn switch_high_speed(&self) -> Result<bool> {
        let mut status = [0u8; 64];
        // Mode 1 (switch), Group 1 = Function 1 (High-Speed 50 MHz), Groups 2..6 = 0xF (no change).
        let cmd = Command::new(6, 0x80FF_FFF1, ResponseType::R1).with_data(true);
        let spec = TransferSpec {
            block_len: status.len(),
            block_count: 1,
            multi: false,
            from_card: true,
            send_stop: false,
        };
        self.data_transfer(cmd, spec, &mut status)?;
        // SD Physical Spec Table 4-11: bits [379:376] (byte 16 low nibble) = Group 1 selection.
        if (status[16] & 0x0F) == 1 {
            self.set_high_speed(true)?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    pub fn set_1v8_signaling(&self, enable: bool) -> Result<()> {
        let mut ctrl = self.regs.read16(REG_HOST_CONTROL2);
        if enable {
            ctrl |= HOST_CONTROL2_1V8;
        } else {
            ctrl &= !HOST_CONTROL2_1V8;
        }
        self.regs.write16(REG_HOST_CONTROL2, ctrl);
        Ok(())
    }

    pub fn set_uhs_mode(&self, mode: UhsMode) -> Result<()> {
        let mut ctrl = self.regs.read16(REG_HOST_CONTROL2);
        ctrl &= !HOST_CONTROL2_UHS_MODE_MASK;
        ctrl |= mode.bits() & HOST_CONTROL2_UHS_MODE_MASK;
        self.regs.write16(REG_HOST_CONTROL2, ctrl);
        Ok(())
    }

    pub fn enable_hs400(&self) -> Result<()> {
        self.set_bus_width(BusWidth::Bits8)?;
        self.set_1v8_signaling(true)?;
        self.set_uhs_mode(UhsMode::Hs400)
    }

    fn check_error(&self, normal: u16) -> Result<()> {
        let err = self.regs.read16(REG_ERROR_INT_STAT);
        if err != 0 {
            self.regs.write16(REG_ERROR_INT_STAT, err);
            if normal & NORMAL_INT_ERROR != 0 {
                self.regs.write16(REG_NORMAL_INT_STAT, NORMAL_INT_ERROR);
            }
            return Err(map_error(err));
        }
        if normal & NORMAL_INT_ERROR != 0 {
            self.regs.write16(REG_NORMAL_INT_STAT, NORMAL_INT_ERROR);
            return Err("sdhci error");
        }
        Ok(())
    }

    fn wait_bits(&self, want: u16) -> Result<()> {
        for _ in 0..self.poll_limit {
            let normal = self.regs.read16(REG_NORMAL_INT_STAT);
            self.check_error(normal)?;
            if normal & want != 0 {
                self.regs.write16(REG_NORMAL_INT_STAT, want);
                return Ok(());
            }
        }
        Err("sdhci poll timeout")
    }

    fn wait_inhibit(&self, data: bool) -> Result<()> {
        let mask =
            if data { PRESENT_CMD_INHIBIT | PRESENT_DAT_INHIBIT } else { PRESENT_CMD_INHIBIT };
        for _ in 0..self.poll_limit {
            let normal = self.regs.read16(REG_NORMAL_INT_STAT);
            self.check_error(normal)?;
            if self.regs.read32(REG_PRESENT_STATE) & mask == 0 {
                return Ok(());
            }
        }
        Err("sdhci inhibit timeout")
    }

    fn wait_present(&self, mask: u32) -> Result<()> {
        // Fast path: present state is one MMIO read; only inspect status on stall.
        for _ in 0..self.poll_limit {
            if self.regs.read32(REG_PRESENT_STATE) & mask != 0 {
                return Ok(());
            }
            let normal = self.regs.read16(REG_NORMAL_INT_STAT);
            self.check_error(normal)?;
        }
        Err("sdhci buffer timeout")
    }

    fn issue_command_now(&self, cmd: Command) -> Result<Response> {
        self.regs.write32(REG_ARGUMENT, cmd.argument);
        self.regs.write16(REG_COMMAND, cmd.command_word());
        self.wait_bits(NORMAL_INT_CMD_COMPLETE)?;
        let mut raw = [0u32; 4];
        match cmd.response {
            ResponseType::None => {}
            ResponseType::R2 => {
                raw[0] = self.regs.read32(REG_RESPONSE0);
                raw[1] = self.regs.read32(REG_RESPONSE1);
                raw[2] = self.regs.read32(REG_RESPONSE2);
                raw[3] = self.regs.read32(REG_RESPONSE3);
            }
            _ => {
                raw[0] = self.regs.read32(REG_RESPONSE0);
            }
        }
        if matches!(cmd.response, ResponseType::R5) {
            check_sdio_r5(raw[0])?;
        }
        Ok(Response { raw })
    }

    pub fn send_command(&self, cmd: Command) -> Result<Response> {
        if cmd.data_present {
            return Err("sdhci data command requires data transfer");
        }
        self.wait_inhibit(false)?;
        self.issue_command_now(cmd)
    }

    pub fn go_idle_state(&self) -> Result<()> {
        self.send_command(Command::new(0, 0, ResponseType::None))?;
        Ok(())
    }

    pub fn send_op_cond(&self, ocr: u32) -> Result<Response> {
        self.send_command(Command::new(1, ocr, ResponseType::R3))
    }

    pub fn app_cmd(&self, rca: u16) -> Result<Response> {
        self.send_command(Command::new(55, u32::from(rca) << 16, ResponseType::R1))
    }

    pub fn sd_send_op_cond(&self, rca: u16, ocr: u32) -> Result<Response> {
        self.app_cmd(rca)?;
        self.send_command(Command::new(41, ocr, ResponseType::R3))
    }

    pub fn all_send_cid(&self) -> Result<Response> {
        self.send_command(Command::new(2, 0, ResponseType::R2))
    }

    pub fn send_relative_addr(&self) -> Result<u16> {
        let resp = self.send_command(Command::new(3, 0, ResponseType::R6))?;
        Ok((resp.word0() >> 16) as u16)
    }

    pub fn select_card(&self, rca: u16) -> Result<Response> {
        self.send_command(Command::new(7, u32::from(rca) << 16, ResponseType::R1b))
    }

    pub fn send_if_cond(&self, vhs: u8, check_pattern: u8) -> Result<Response> {
        let arg = (u32::from(vhs & 0x0F) << 8) | u32::from(check_pattern);
        self.send_command(Command::new(8, arg, ResponseType::R7))
    }

    pub fn set_block_len(&self, len: u32) -> Result<Response> {
        if len == 0 {
            return Err("sdhci invalid block length");
        }
        self.send_command(Command::new(16, len, ResponseType::R1))
    }

    pub fn stop_transmission(&self) -> Result<Response> {
        self.send_command(Command::new(12, 0, ResponseType::R1b))
    }

    fn validate_block(&self, block_len: usize) -> Result<()> {
        let max = self.capabilities().max_block_len;
        if block_len == 0 || block_len > max {
            return Err("sdhci invalid block size");
        }
        Ok(())
    }

    fn validate_blocks(&self, block_len: usize, total_len: usize) -> Result<u16> {
        self.validate_block(block_len)?;
        if total_len == 0 || !total_len.is_multiple_of(block_len) {
            return Err("sdhci block length mismatch");
        }
        let count = total_len / block_len;
        if count > usize::from(u16::MAX) {
            return Err("sdhci too many blocks");
        }
        Ok(count as u16)
    }

    fn wait_pio_ready(&self, from_card: bool) -> Result<()> {
        let ready_bit = if from_card { NORMAL_INT_BUF_READ_READY } else { NORMAL_INT_BUF_WRITE_READY };
        let present_bit = if from_card { PRESENT_BUF_READ_ENABLE } else { PRESENT_BUF_WRITE_ENABLE };
        for _ in 0..self.poll_limit {
            let normal = self.regs.read16(REG_NORMAL_INT_STAT);
            self.check_error(normal)?;
            if normal & ready_bit != 0 {
                self.regs.write16(REG_NORMAL_INT_STAT, ready_bit);
                return Ok(());
            }
            if self.regs.read32(REG_PRESENT_STATE) & present_bit != 0 {
                return Ok(());
            }
        }
        Err("sdhci buffer timeout")
    }

    fn pio_transfer(&self, from_card: bool, block_len: usize, buf: &mut [u8]) -> Result<()> {
        for chunk in buf.chunks_mut(block_len.max(1)) {
            self.wait_pio_ready(from_card)?;
            let words = chunk.len().div_ceil(4);
            if from_card {
                for index in 0..words {
                    self.wait_present(PRESENT_BUF_READ_ENABLE)?;
                    let word = self.regs.read32(REG_BUFFER_DATA_PORT);
                    let bytes = word.to_le_bytes();
                    let start = index * 4;
                    let count = core::cmp::min(4, chunk.len() - start);
                    chunk[start..start + count].copy_from_slice(&bytes[..count]);
                }
            } else {
                for index in 0..words {
                    let start = index * 4;
                    let count = core::cmp::min(4, chunk.len() - start);
                    let mut bytes = [0u8; 4];
                    bytes[..count].copy_from_slice(&chunk[start..start + count]);
                    let word = u32::from_le_bytes(bytes);
                    self.wait_present(PRESENT_BUF_WRITE_ENABLE)?;
                    self.regs.write32(REG_BUFFER_DATA_PORT, word);
                }
            }
        }
        Ok(())
    }

    fn data_transfer(&self, cmd: Command, spec: TransferSpec, buf: &mut [u8]) -> Result<()> {
        let dir = if spec.from_card { DmaDirection::FromCard } else { DmaDirection::ToCard };
        self.wait_inhibit(true)?;
        // Clear any stale interrupt status bits (e.g. XFER_COMPLETE from a prior R1b CMD7).
        self.regs.write16(REG_NORMAL_INT_STAT, 0x00FF);
        self.regs.write16(REG_ERROR_INT_STAT, 0xFFFF);
        let dma = self.dma;
        let dma_addr = if let Some(seam) = dma {
            let raw = seam.prepare_dma(buf, dir)?;
            let addr = validate_dma_address(raw, buf.len())?;
            seam.sync_for_device(buf, u64::from(addr), dir);
            Some(addr)
        } else {
            None
        };
        let use_dma = dma.is_some();
        self.regs.write16(REG_BLOCK_SIZE, (spec.block_len as u16) & BLOCK_SIZE_MASK);
        self.regs.write16(REG_BLOCK_COUNT, spec.block_count);
        self.regs.write16(REG_TRANSFER_MODE, transfer_mode(use_dma, spec.from_card, spec.multi));
        if let Some(addr) = dma_addr {
            self.regs.write32(REG_SDMA_ADDR, addr);
        }
        let result = (|| -> Result<()> {
            let _ = self.issue_command_now(cmd)?;
            if !use_dma {
                self.pio_transfer(spec.from_card, spec.block_len, buf)?;
            }
            self.wait_bits(NORMAL_INT_XFER_COMPLETE)
        })();
        if let (Some(seam), Some(addr)) = (dma, dma_addr) {
            seam.sync_for_cpu(buf, u64::from(addr), dir);
        }
        result?;
        if spec.send_stop {
            self.stop_transmission()?;
            self.wait_inhibit(true)?;
        }
        Ok(())
    }

    pub fn read_block(&self, lba: u32, buf: &mut [u8]) -> Result<()> {
        self.validate_block(buf.len())?;
        let cmd = Command::new(17, lba, ResponseType::R1).with_data(true);
        let spec = TransferSpec {
            block_len: buf.len(),
            block_count: 1,
            multi: false,
            from_card: true,
            send_stop: false,
        };
        self.data_transfer(cmd, spec, buf)
    }

    pub fn read_blocks(&self, lba: u32, block_len: usize, buf: &mut [u8]) -> Result<()> {
        let block_count = self.validate_blocks(block_len, buf.len())?;
        let cmd = Command::new(18, lba, ResponseType::R1).with_data(true);
        let spec =
            TransferSpec { block_len, block_count, multi: true, from_card: true, send_stop: true };
        self.data_transfer(cmd, spec, buf)
    }

    pub fn write_block(&self, lba: u32, buf: &mut [u8]) -> Result<()> {
        self.validate_block(buf.len())?;
        let cmd = Command::new(24, lba, ResponseType::R1).with_data(true);
        let spec = TransferSpec {
            block_len: buf.len(),
            block_count: 1,
            multi: false,
            from_card: false,
            send_stop: false,
        };
        self.data_transfer(cmd, spec, buf)
    }

    pub fn write_blocks(&self, lba: u32, block_len: usize, buf: &mut [u8]) -> Result<()> {
        let block_count = self.validate_blocks(block_len, buf.len())?;
        let cmd = Command::new(25, lba, ResponseType::R1).with_data(true);
        let spec =
            TransferSpec { block_len, block_count, multi: true, from_card: false, send_stop: true };
        self.data_transfer(cmd, spec, buf)
    }

    /// CMD5 (`IO_SEND_OP_COND`) with 2.7-3.6V OCR window and optional 1.8V request.
    pub fn sdio_send_op_cond(&self, s18r: bool) -> Result<u32> {
        let mut arg = OCR_VOLTAGE_27_36;
        if s18r {
            arg |= OCR_S18R;
        }
        let resp = self.send_command(Command::new(5, arg, ResponseType::R4))?;
        Ok(resp.word0())
    }

    /// CMD52 (`IO_RW_DIRECT`) single-byte read or write; returns the R5 data byte.
    pub fn sdio_rw_direct(&self, write: bool, func: u8, addr: u32, data: u8) -> Result<u8> {
        validate_sdio_func_addr(func, addr)?;
        let mut arg = (u32::from(func) << 28) | ((addr & 0x1FFFF) << 9) | u32::from(data);
        if write {
            arg |= SDIO_RW_WRITE;
        }
        let resp = self.send_command(Command::new(52, arg, ResponseType::R5))?;
        Ok((resp.word0() & 0xFF) as u8)
    }

    pub fn sdio_read_byte(&self, func: u8, addr: u32) -> Result<u8> {
        self.sdio_rw_direct(false, func, addr, 0)
    }

    pub fn sdio_write_byte(&self, func: u8, addr: u32, data: u8) -> Result<u8> {
        self.sdio_rw_direct(true, func, addr, data)
    }

    /// CMD53 (`IO_RW_EXTENDED`) byte or block transfer over PIO or SDMA.
    pub fn sdio_rw_extended(&self, req: SdioRwExtended, data: &mut [u8]) -> Result<()> {
        validate_sdio_func_addr(req.func, req.addr)?;
        if data.is_empty() {
            return Err("sdio empty transfer");
        }
        let (block_len, block_count, multi, count) = if req.block_mode {
            self.validate_block(req.block_len)?;
            if !data.len().is_multiple_of(req.block_len) {
                return Err("sdio block length mismatch");
            }
            let blocks = data.len() / req.block_len;
            if blocks > 512 {
                return Err("sdio invalid block count");
            }
            let multi = blocks > 1;
            (req.block_len, blocks as u16, multi, (blocks & 0x1FF) as u32)
        } else {
            if data.len() > 512 {
                return Err("sdio byte mode exceeds 512 bytes");
            }
            self.validate_block(data.len())?;
            (data.len(), 1, false, (data.len() & 0x1FF) as u32)
        };
        let mut arg = (u32::from(req.func) << 28) | ((req.addr & 0x1FFFF) << 9) | count;
        if req.write {
            arg |= SDIO_RW_WRITE;
        }
        if req.block_mode {
            arg |= SDIO_CMD53_BLOCK_MODE;
        }
        if req.increment {
            arg |= SDIO_CMD53_INCREMENT;
        }
        let cmd = Command::new(53, arg, ResponseType::R5).with_data(true);
        let spec =
            TransferSpec { block_len, block_count, multi, from_card: !req.write, send_stop: false };
        self.data_transfer(cmd, spec, data)
    }

    /// Enable or disable the CARD_INT status and signal bits.
    pub fn set_card_interrupt_enable(&self, enable: bool) -> Result<()> {
        let mut status_enable = self.regs.read16(REG_NORMAL_INT_STAT_ENABLE);
        let mut signal_enable = self.regs.read16(REG_NORMAL_INT_SIGNAL_ENABLE);
        if enable {
            status_enable |= NORMAL_INT_CARD_INT;
            signal_enable |= NORMAL_INT_CARD_INT;
        } else {
            status_enable &= !NORMAL_INT_CARD_INT;
            signal_enable &= !NORMAL_INT_CARD_INT;
        }
        self.regs.write16(REG_NORMAL_INT_STAT_ENABLE, status_enable);
        self.regs.write16(REG_NORMAL_INT_SIGNAL_ENABLE, signal_enable);
        Ok(())
    }

    pub fn card_interrupt_pending(&self) -> bool {
        self.regs.read16(REG_NORMAL_INT_STAT) & NORMAL_INT_CARD_INT != 0
    }

    pub fn ack_card_interrupt(&self) -> Result<()> {
        self.regs.write16(REG_NORMAL_INT_STAT, NORMAL_INT_CARD_INT);
        Ok(())
    }

    pub fn take_card_interrupt(&self) -> bool {
        if self.card_interrupt_pending() {
            self.regs.write16(REG_NORMAL_INT_STAT, NORMAL_INT_CARD_INT);
            true
        } else {
            false
        }
    }
}
