//! Everest ES8388 stereo audio codec over I2C.

use crate::Result;
use crate::devaudio::{
    AudioDmaBackend, AudioSettings, DmaProgress, DmaWindow, PcmFormat,
};

pub const ES8388_ADDR_0X10: u8 = 0x10;
pub const ES8388_ADDR_0X11: u8 = 0x11;
pub const ES8388_ADDR_PRIMARY: u8 = ES8388_ADDR_0X10;
pub const ES8388_ADDR_SECONDARY: u8 = ES8388_ADDR_0X11;
pub const ES8388_OPI5PRO_I2C3_ADDR: u8 = ES8388_ADDR_0X11;
pub const ES8388_OPI_RV2_I2C_ADDR: u8 = ES8388_ADDR_0X10;
pub const ES8388_REG_COUNT: usize = 0x35;

// Control and power registers.
pub const REG_CONTROL1: u8 = 0x00;
pub const REG_CONTROL2: u8 = 0x01;
pub const REG_CHIPPOWER: u8 = 0x02;
pub const REG_ADCPOWER: u8 = 0x03;
pub const REG_DACPOWER: u8 = 0x04;
pub const REG_ANAVOLMANAG: u8 = 0x07;
pub const REG_MASTERMODE: u8 = 0x08;
// ADC control registers.
pub const REG_ADCCONTROL1: u8 = 0x09;
pub const REG_ADCCONTROL2: u8 = 0x0A;
pub const REG_ADCCONTROL3: u8 = 0x0B;
pub const REG_ADCCONTROL4: u8 = 0x0C;
pub const REG_ADCCONTROL5: u8 = 0x0D;
pub const REG_ADCCONTROL6: u8 = 0x0E;
pub const REG_ADCCONTROL7: u8 = 0x0F;
pub const REG_ADCCONTROL8: u8 = 0x10;
pub const REG_ADCCONTROL9: u8 = 0x11;
pub const REG_ADCCONTROL10: u8 = 0x12;
pub const REG_ADCCONTROL11: u8 = 0x13;
pub const REG_ADCCONTROL12: u8 = 0x14;
pub const REG_ADCCONTROL13: u8 = 0x15;
pub const REG_ADCCONTROL14: u8 = 0x16;
// DAC control registers.
pub const REG_DACCONTROL1: u8 = 0x17;
pub const REG_DACCONTROL2: u8 = 0x18;
pub const REG_DACCONTROL3: u8 = 0x19;
pub const REG_DACCONTROL4: u8 = 0x1A;
pub const REG_DACCONTROL5: u8 = 0x1B;
pub const REG_DACCONTROL6: u8 = 0x1C;
pub const REG_DACCONTROL7: u8 = 0x1D;
pub const REG_DACCONTROL8: u8 = 0x1E;
pub const REG_DACCONTROL9: u8 = 0x1F;
pub const REG_DACCONTROL10: u8 = 0x20;
pub const REG_DACCONTROL11: u8 = 0x21;
pub const REG_DACCONTROL12: u8 = 0x22;
pub const REG_DACCONTROL13: u8 = 0x23;
pub const REG_DACCONTROL14: u8 = 0x24;
pub const REG_DACCONTROL15: u8 = 0x25;
pub const REG_DACCONTROL16: u8 = 0x26;
pub const REG_DACCONTROL17: u8 = 0x27;
pub const REG_DACCONTROL18: u8 = 0x28;
pub const REG_DACCONTROL19: u8 = 0x29;
pub const REG_DACCONTROL20: u8 = 0x2A;
pub const REG_DACCONTROL21: u8 = 0x2B;
pub const REG_DACCONTROL22: u8 = 0x2C;
pub const REG_DACCONTROL23: u8 = 0x2D;
pub const REG_DACCONTROL24: u8 = 0x2E;
pub const REG_DACCONTROL25: u8 = 0x2F;
pub const REG_DACCONTROL26: u8 = 0x30;
pub const REG_DACCONTROL27: u8 = 0x31;
pub const REG_DACCONTROL28: u8 = 0x32;
pub const REG_DACCONTROL29: u8 = 0x33;
pub const REG_DACCONTROL30: u8 = 0x34;

pub const CONTROL1_RESET: u8 = 1 << 7;
pub const ADC_POWER_ON: u8 = 0x09;
pub const ADC_POWER_OFF: u8 = 0xFF;
pub const DACPOWER_PDN_DACL: u8 = 1 << 7;
pub const DACPOWER_PDN_DACR: u8 = 1 << 6;
pub const DACPOWER_LOUT1: u8 = 1 << 5;
pub const DACPOWER_ROUT1: u8 = 1 << 4;
pub const DACPOWER_LOUT2: u8 = 1 << 3;
pub const DACPOWER_ROUT2: u8 = 1 << 2;
pub const DACPOWER_ALL_OFF: u8 = DACPOWER_PDN_DACL | DACPOWER_PDN_DACR;

pub const MASTERMODE_MSC: u8 = 1 << 7;
pub const MASTERMODE_MCLKDIV2: u8 = 1 << 6;
pub const MASTERMODE_BCLK_INV: u8 = 1 << 5;
pub const MASTERMODE_BCLKDIV_MASK: u8 = 0x1F;
pub const DACCONTROL3_MUTE: u8 = 1 << 2;
pub const DACCONTROL3_SOFT_RAMP: u8 = 1 << 5;
pub const DACCONTROL16_LMIX_SHIFT: u8 = 3;
pub const DACCONTROL16_RMIX_SHIFT: u8 = 0;
pub const DACCONTROL17_LD2LO: u8 = 1 << 7;
pub const DACCONTROL17_LI2LO: u8 = 1 << 6;
pub const DACCONTROL17_GAIN_0DB: u8 = 0x10;
pub const DACCONTROL20_RD2RO: u8 = 1 << 7;
pub const DACCONTROL20_RI2RO: u8 = 1 << 6;
pub const DACCONTROL21_SAME_LRCK: u8 = 1 << 7;
pub const ADC_FS_MODE_DOUBLE: u8 = 1 << 5;
pub const ADC_FS_RATIO_MASK: u8 = 0x1F;
pub const DAC_FS_MODE_DOUBLE: u8 = 1 << 5;
pub const DAC_FS_RATIO_MASK: u8 = 0x1F;
pub const DAC_WORD_MASK: u8 = 0x38;
pub const DAC_FORMAT_MASK: u8 = 0x06;
pub const DAC_FORMAT_SHIFT: u8 = 1;
pub const ADC_WORD_MASK: u8 = 0x1C;
pub const ADC_FORMAT_MASK: u8 = 0x03;
pub const ADC_WORD_SHIFT: u8 = 2;

pub const DAC_VOLUME_MAX: u8 = 0xC0;
pub const ADC_VOLUME_MAX: u8 = 0xC0;
pub const ADC_PGA_MAX_STEPS: u8 = 8;
pub const OUTPUT_VOLUME_0DB: u8 = 0x1E;
pub const OUTPUT_VOLUME_MAX: u8 = 0x21;
pub const VOLUME_PERCENT_MAX: u8 = 100;

pub const DEFAULT_MCLK_HZ: u32 = 12_288_000;

/// The 7-bit I2C transports an ES8388 control link can run over.
pub trait I2cBus {
    fn write(&self, addr7: u8, data: &[u8]) -> Result<()>;
    fn write_read(&self, addr7: u8, tx: &[u8], rx: &mut [u8]) -> Result<()>;
}

impl<T: I2cBus + ?Sized> I2cBus for &T {
    fn write(&self, addr7: u8, data: &[u8]) -> Result<()> {
        (**self).write(addr7, data)
    }

    fn write_read(&self, addr7: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
        (**self).write_read(addr7, tx, rx)
    }
}

#[cfg(any(test, feature = "drv-rk3588-aux"))]
impl<M: crate::rk3588_aux::Mmio32> I2cBus for crate::rk3588_aux::RkI2c<M> {
    fn write(&self, addr7: u8, data: &[u8]) -> Result<()> {
        crate::rk3588_aux::RkI2c::write(self, addr7, data)
    }

    fn write_read(&self, addr7: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
        crate::rk3588_aux::RkI2c::write_read(self, addr7, tx, rx)
    }
}

#[cfg(any(test, feature = "drv-k1-aux"))]
impl<'a, M: crate::k1_aux::Mmio32> I2cBus for crate::k1_aux::K1I2c<'a, M> {
    fn write(&self, addr7: u8, data: &[u8]) -> Result<()> {
        self.write_bytes(addr7, data)
    }

    fn write_read(&self, addr7: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
        if tx.len() != 1 {
            return Err("es8388: k1 i2c read expects one register byte");
        }
        if rx.is_empty() {
            return Err("es8388: empty i2c read");
        }
        self.read_reg_bytes(addr7, tx[0], rx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I2sRole {
    Slave,
    Master,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WordLength {
    Bits16,
    Bits18,
    Bits20,
    Bits24,
    Bits32,
}

impl WordLength {
    pub const fn bits(self) -> u8 {
        match self {
            Self::Bits16 => 16,
            Self::Bits18 => 18,
            Self::Bits20 => 20,
            Self::Bits24 => 24,
            Self::Bits32 => 32,
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            Self::Bits24 => 0b000,
            Self::Bits20 => 0b001,
            Self::Bits18 => 0b010,
            Self::Bits16 => 0b011,
            Self::Bits32 => 0b100,
        }
    }

    pub const fn from_bits(bits: u8) -> Result<Self> {
        match bits {
            16 => Ok(Self::Bits16),
            18 => Ok(Self::Bits18),
            20 => Ok(Self::Bits20),
            24 => Ok(Self::Bits24),
            32 => Ok(Self::Bits32),
            _ => Err("es8388: unsupported word length"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum I2sFormat {
    I2s,
    LeftJustified,
    RightJustified,
    DspPcm,
}

impl I2sFormat {
    pub const fn code(self) -> u8 {
        match self {
            Self::I2s => 0,
            Self::LeftJustified => 1,
            Self::RightJustified => 2,
            Self::DspPcm => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdcInput {
    Line1,
    Line2,
    Differential,
}

impl AdcInput {
    pub const fn bits(self) -> u8 {
        match self {
            Self::Line1 => 0x00,
            Self::Line2 => 0x50,
            Self::Differential => 0xF0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MixerInput {
    Line1,
    Line2,
    Adc,
}

impl MixerInput {
    pub const fn code(self) -> u8 {
        match self {
            Self::Line1 => 0b000,
            Self::Line2 => 0b001,
            Self::Adc => 0b011,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DacOutputs(u8);

impl DacOutputs {
    pub const NONE: Self = Self(0);
    pub const LOUT1: Self = Self(DACPOWER_LOUT1);
    pub const ROUT1: Self = Self(DACPOWER_ROUT1);
    pub const LOUT2: Self = Self(DACPOWER_LOUT2);
    pub const ROUT2: Self = Self(DACPOWER_ROUT2);
    pub const LINE1: Self = Self(DACPOWER_LOUT1 | DACPOWER_ROUT1);
    pub const LINE2: Self = Self(DACPOWER_LOUT2 | DACPOWER_ROUT2);
    pub const BOTH: Self =
        Self(DACPOWER_LOUT1 | DACPOWER_ROUT1 | DACPOWER_LOUT2 | DACPOWER_ROUT2);

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl core::ops::BitOr for DacOutputs {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DacOutputChannel {
    Lout1,
    Rout1,
    Lout2,
    Rout2,
}

impl DacOutputChannel {
    pub const fn reg(self) -> u8 {
        match self {
            Self::Lout1 => REG_DACCONTROL24,
            Self::Rout1 => REG_DACCONTROL25,
            Self::Lout2 => REG_DACCONTROL26,
            Self::Rout2 => REG_DACCONTROL27,
        }
    }
}

pub const SUPPORTED_SAMPLE_RATES: [u32; 12] = [
    8_000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 64_000, 88_200,
    96_000,
];

pub fn is_supported_sample_rate(rate: u32) -> bool {
    SUPPORTED_SAMPLE_RATES.contains(&rate)
}

pub fn is_double_speed(rate: u32) -> bool {
    rate > 48_000
}

pub fn fs_ratio_code(mclk_hz: u32, sample_rate_hz: u32) -> Result<u8> {
    if mclk_hz == 0 || sample_rate_hz == 0 {
        return Err("es8388: zero clock rate");
    }
    if !is_supported_sample_rate(sample_rate_hz) {
        return Err("es8388: unsupported sample rate");
    }
    if !mclk_hz.is_multiple_of(sample_rate_hz) {
        return Err("es8388: unsupported mclk/fs ratio");
    }
    let code = match mclk_hz / sample_rate_hz {
        128 => 0b00000,
        192 => 0b00001,
        256 => 0b00010,
        384 => 0b00011,
        512 => 0b00100,
        576 => 0b00101,
        768 => 0b00110,
        1024 => 0b00111,
        1152 => 0b01000,
        1408 => 0b01001,
        1536 => 0b01010,
        2112 => 0b01011,
        2304 => 0b01100,
        125 => 0b10000,
        136 => 0b10001,
        250 => 0b10010,
        272 => 0b10011,
        375 => 0b10100,
        500 => 0b10101,
        544 => 0b10110,
        750 => 0b10111,
        1000 => 0b11000,
        1088 => 0b11001,
        1496 => 0b11010,
        1500 => 0b11011,
        _ => return Err("es8388: unsupported mclk/fs ratio"),
    };
    Ok(code)
}

pub fn fs_control_value(mclk_hz: u32, sample_rate_hz: u32) -> Result<u8> {
    let ratio = fs_ratio_code(mclk_hz, sample_rate_hz)?;
    Ok((ratio & 0x1F) | if is_double_speed(sample_rate_hz) { 1 << 5 } else { 0 })
}

pub fn volume_percent_to_steps(percent: u8) -> Result<u8> {
    if percent > VOLUME_PERCENT_MAX {
        return Err("es8388: volume percent out of range");
    }
    let steps = (u32::from(VOLUME_PERCENT_MAX - percent) * u32::from(DAC_VOLUME_MAX) + 50) / 100;
    Ok(steps as u8)
}

pub fn dac_control1_value(word_length: WordLength, format: I2sFormat) -> u8 {
    (word_length.code() << 3) | ((format.code() << DAC_FORMAT_SHIFT) & DAC_FORMAT_MASK)
}

pub fn adc_control4_value(word_length: WordLength, format: I2sFormat) -> u8 {
    (word_length.code() << ADC_WORD_SHIFT) | (format.code() & ADC_FORMAT_MASK)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct I2sConfig {
    pub role: I2sRole,
    pub word_length: WordLength,
    pub format: I2sFormat,
    pub sample_rate_hz: u32,
    pub mclk_div2: bool,
    pub bclk_inv: bool,
    pub bclk_div: u8,
}

impl Default for I2sConfig {
    fn default() -> Self {
        Self {
            role: I2sRole::Slave,
            word_length: WordLength::Bits16,
            format: I2sFormat::I2s,
            sample_rate_hz: 48_000,
            mclk_div2: false,
            bclk_inv: false,
            bclk_div: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodecConfig {
    pub i2s: I2sConfig,
    pub dac_outputs: DacOutputs,
    pub adc_input: AdcInput,
    pub adc_enabled: bool,
    pub dac_volume_left: u8,
    pub dac_volume_right: u8,
    pub adc_pga_left: u8,
    pub adc_pga_right: u8,
    pub output_volume: u8,
    pub muted: bool,
}

impl Default for CodecConfig {
    fn default() -> Self {
        Self {
            i2s: I2sConfig::default(),
            dac_outputs: DacOutputs::BOTH,
            adc_input: AdcInput::Line1,
            adc_enabled: true,
            dac_volume_left: 0,
            dac_volume_right: 0,
            adc_pga_left: 0,
            adc_pga_right: 0,
            output_volume: OUTPUT_VOLUME_0DB,
            muted: false,
        }
    }
}

const fn default_regs() -> [u8; ES8388_REG_COUNT] {
    let mut regs = [0u8; ES8388_REG_COUNT];
    regs[REG_CONTROL1 as usize] = 0x06;
    regs[REG_CONTROL2 as usize] = 0x5C;
    regs[REG_CHIPPOWER as usize] = 0xC3;
    regs[REG_ADCPOWER as usize] = 0xFC;
    regs[REG_DACPOWER as usize] = 0xC0;
    regs[REG_MASTERMODE as usize] = 0x80;
    regs[REG_ADCCONTROL5 as usize] = 0x06;
    regs[REG_ADCCONTROL6 as usize] = 0x30;
    regs[REG_DACCONTROL2 as usize] = 0x06;
    regs[REG_DACCONTROL4 as usize] = 0xC0;
    regs[REG_DACCONTROL5 as usize] = 0xC0;
    regs[REG_DACCONTROL6 as usize] = 0x08;
    regs[REG_DACCONTROL17 as usize] = 0x38;
    regs[REG_DACCONTROL18 as usize] = 0x38;
    regs[REG_DACCONTROL19 as usize] = 0x38;
    regs[REG_DACCONTROL20 as usize] = 0x38;
    regs
}

fn validate_reg(reg: u8) -> Result<()> {
    if usize::from(reg) >= ES8388_REG_COUNT {
        return Err("es8388: register out of range");
    }
    Ok(())
}

pub fn validate_address(addr7: u8) -> Result<()> {
    if addr7 != ES8388_ADDR_0X10 && addr7 != ES8388_ADDR_0X11 {
        return Err("es8388: unsupported i2c address");
    }
    Ok(())
}

pub struct Es8388<B: I2cBus> {
    bus: B,
    addr: u8,
    mclk_hz: u32,
    regs: [u8; ES8388_REG_COUNT],
}

impl<B: I2cBus> Es8388<B> {
    pub fn new(bus: B, addr: u8) -> Result<Self> {
        Self::with_mclk(bus, addr, DEFAULT_MCLK_HZ)
    }

    pub fn primary(bus: B) -> Result<Self> {
        Self::new(bus, ES8388_ADDR_PRIMARY)
    }

    pub fn secondary(bus: B) -> Result<Self> {
        Self::new(bus, ES8388_ADDR_SECONDARY)
    }

    pub fn with_mclk(bus: B, addr: u8, mclk_hz: u32) -> Result<Self> {
        validate_address(addr)?;
        if mclk_hz == 0 {
            return Err("es8388: zero mclk");
        }
        Ok(Self {
            bus,
            addr,
            mclk_hz,
            regs: default_regs(),
        })
    }

    pub fn address(&self) -> u8 {
        self.addr
    }

    pub fn mclk_hz(&self) -> u32 {
        self.mclk_hz
    }

    pub fn set_mclk(&mut self, mclk_hz: u32) -> Result<()> {
        if mclk_hz == 0 {
            return Err("es8388: zero mclk");
        }
        self.mclk_hz = mclk_hz;
        Ok(())
    }

    pub fn bus(&self) -> &B {
        &self.bus
    }

    pub fn cached_reg(&self, reg: u8) -> Result<u8> {
        validate_reg(reg)?;
        Ok(self.regs[usize::from(reg)])
    }

    pub fn write_reg(&mut self, reg: u8, val: u8) -> Result<()> {
        validate_reg(reg)?;
        self.bus.write(self.addr, &[reg, val])?;
        self.regs[usize::from(reg)] = val;
        Ok(())
    }

    pub fn read_reg(&mut self, reg: u8) -> Result<u8> {
        validate_reg(reg)?;
        let mut val = [0u8; 1];
        self.bus.write_read(self.addr, &[reg], &mut val)?;
        self.regs[usize::from(reg)] = val[0];
        Ok(val[0])
    }

    pub fn update_bits(&mut self, reg: u8, mask: u8, val: u8) -> Result<()> {
        let old = self.cached_reg(reg)?;
        self.write_reg(reg, (old & !mask) | (val & mask))
    }

    pub fn reset(&mut self) -> Result<()> {
        self.write_reg(REG_CONTROL1, CONTROL1_RESET)?;
        self.write_reg(REG_CONTROL1, 0)?;
        self.regs = default_regs();
        self.regs[REG_CONTROL1 as usize] = 0;
        Ok(())
    }

    pub fn init(&mut self, config: &CodecConfig) -> Result<()> {
        if config.dac_volume_left > DAC_VOLUME_MAX || config.dac_volume_right > DAC_VOLUME_MAX {
            return Err("es8388: dac volume out of range");
        }
        if config.adc_pga_left > ADC_PGA_MAX_STEPS || config.adc_pga_right > ADC_PGA_MAX_STEPS {
            return Err("es8388: adc pga gain out of range");
        }
        if config.output_volume > OUTPUT_VOLUME_MAX {
            return Err("es8388: output volume out of range");
        }
        let i2s = config.i2s;
        if i2s.bclk_div > MASTERMODE_BCLKDIV_MASK {
            return Err("es8388: bclk divider out of range");
        }
        let fs = fs_control_value(self.mclk_hz, i2s.sample_rate_hz)?;
        let master = Self::master_mode_value(i2s);
        let dac1 = dac_control1_value(i2s.word_length, i2s.format);
        let adc4 = adc_control4_value(i2s.word_length, i2s.format);
        let dacpower = if config.dac_outputs.bits() == 0 {
            DACPOWER_ALL_OFF
        } else {
            config.dac_outputs.bits()
        };
        let dac3 = if config.muted {
            DACCONTROL3_MUTE
        } else {
            DACCONTROL3_SOFT_RAMP
        };

        self.reset()?;
        self.write_reg(REG_DACCONTROL3, DACCONTROL3_MUTE)?;
        self.write_reg(REG_CONTROL2, 0x50)?;
        self.write_reg(REG_CHIPPOWER, 0x00)?;
        self.write_reg(REG_MASTERMODE, master)?;
        self.write_reg(REG_DACPOWER, DACPOWER_ALL_OFF)?;
        self.write_reg(REG_CONTROL1, 0x12)?;
        self.write_reg(REG_DACCONTROL1, dac1)?;
        self.write_reg(REG_DACCONTROL2, fs)?;
        self.write_reg(REG_ADCCONTROL4, adc4)?;
        self.write_reg(REG_ADCCONTROL5, fs)?;
        self.write_reg(REG_DACCONTROL16, 0x00)?;
        self.write_reg(
            REG_DACCONTROL17,
            DACCONTROL17_LD2LO | DACCONTROL17_GAIN_0DB,
        )?;
        self.write_reg(
            REG_DACCONTROL20,
            DACCONTROL20_RD2RO | DACCONTROL17_GAIN_0DB,
        )?;
        self.write_reg(REG_DACCONTROL21, DACCONTROL21_SAME_LRCK)?;
        self.write_reg(REG_DACCONTROL23, 0x00)?;
        for reg in [
            REG_DACCONTROL24,
            REG_DACCONTROL25,
            REG_DACCONTROL26,
            REG_DACCONTROL27,
        ] {
            self.write_reg(reg, config.output_volume)?;
        }
        self.write_reg(REG_DACCONTROL4, config.dac_volume_left)?;
        self.write_reg(REG_DACCONTROL5, config.dac_volume_right)?;
        self.write_reg(REG_DACPOWER, dacpower)?;
        self.write_reg(REG_ADCPOWER, ADC_POWER_OFF)?;
        self.write_reg(
            REG_ADCCONTROL1,
            (config.adc_pga_left << 4) | (config.adc_pga_right & 0x0F),
        )?;
        self.write_reg(REG_ADCCONTROL2, config.adc_input.bits())?;
        self.write_reg(REG_ADCCONTROL3, 0x02)?;
        self.write_reg(REG_ADCCONTROL8, 0x00)?;
        self.write_reg(REG_ADCCONTROL9, 0x00)?;
        self.write_reg(REG_ADCCONTROL10, 0xE2)?;
        self.write_reg(REG_ADCCONTROL11, 0xA0)?;
        self.write_reg(REG_ADCCONTROL12, 0x12)?;
        self.write_reg(REG_ADCCONTROL13, 0x06)?;
        self.write_reg(REG_ADCCONTROL14, 0xC3)?;
        self.write_reg(REG_ADCCONTROL7, 0x60)?;
        self.write_reg(
            REG_ADCPOWER,
            if config.adc_enabled {
                ADC_POWER_ON
            } else {
                ADC_POWER_OFF
            },
        )?;
        self.write_reg(REG_CHIPPOWER, 0xF0)?;
        self.write_reg(REG_CHIPPOWER, 0x00)?;
        self.write_reg(REG_DACCONTROL3, dac3)?;
        Ok(())
    }

    fn master_mode_value(i2s: I2sConfig) -> u8 {
        let mut val = i2s.bclk_div & MASTERMODE_BCLKDIV_MASK;
        if i2s.role == I2sRole::Master {
            val |= MASTERMODE_MSC;
        }
        if i2s.mclk_div2 {
            val |= MASTERMODE_MCLKDIV2;
        }
        if i2s.bclk_inv {
            val |= MASTERMODE_BCLK_INV;
        }
        val
    }

    pub fn configure_i2s(&mut self, config: &I2sConfig) -> Result<()> {
        if config.bclk_div > MASTERMODE_BCLKDIV_MASK {
            return Err("es8388: bclk divider out of range");
        }
        let fs = fs_control_value(self.mclk_hz, config.sample_rate_hz)?;
        let master = Self::master_mode_value(*config);
        let dac1 = dac_control1_value(config.word_length, config.format);
        let adc4 = adc_control4_value(config.word_length, config.format);
        self.write_reg(REG_MASTERMODE, master)?;
        self.write_reg(REG_DACCONTROL1, dac1)?;
        self.write_reg(REG_ADCCONTROL4, adc4)?;
        self.write_reg(REG_DACCONTROL2, fs)?;
        self.write_reg(REG_ADCCONTROL5, fs)?;
        Ok(())
    }

    pub fn set_i2s_role(&mut self, role: I2sRole) -> Result<()> {
        let bit = if role == I2sRole::Master {
            MASTERMODE_MSC
        } else {
            0
        };
        self.update_bits(REG_MASTERMODE, MASTERMODE_MSC, bit)
    }

    pub fn set_sample_rate(&mut self, sample_rate_hz: u32) -> Result<()> {
        let fs = fs_control_value(self.mclk_hz, sample_rate_hz)?;
        self.update_bits(REG_DACCONTROL2, DAC_FS_MODE_DOUBLE | DAC_FS_RATIO_MASK, fs)?;
        self.update_bits(REG_ADCCONTROL5, ADC_FS_MODE_DOUBLE | ADC_FS_RATIO_MASK, fs)
    }

    pub fn set_word_length(&mut self, word_length: WordLength) -> Result<()> {
        let code = word_length.code();
        self.update_bits(REG_DACCONTROL1, DAC_WORD_MASK, code << 3)?;
        self.update_bits(REG_ADCCONTROL4, ADC_WORD_MASK, code << ADC_WORD_SHIFT)
    }

    pub fn set_i2s_format(&mut self, format: I2sFormat) -> Result<()> {
        let code = format.code();
        self.update_bits(
            REG_DACCONTROL1,
            DAC_FORMAT_MASK,
            (code << DAC_FORMAT_SHIFT) & DAC_FORMAT_MASK,
        )?;
        self.update_bits(REG_ADCCONTROL4, ADC_FORMAT_MASK, code & ADC_FORMAT_MASK)
    }

    pub fn set_dac_outputs(&mut self, outputs: DacOutputs) -> Result<()> {
        let val = if outputs.bits() == 0 {
            DACPOWER_ALL_OFF
        } else {
            outputs.bits()
        };
        self.write_reg(REG_DACPOWER, val)
    }

    pub fn enable_dac(&mut self, outputs: DacOutputs) -> Result<()> {
        self.set_dac_outputs(outputs)
    }

    pub fn disable_dac(&mut self) -> Result<()> {
        self.write_reg(REG_DACPOWER, DACPOWER_ALL_OFF)
    }

    pub fn enable_adc(&mut self, input: AdcInput) -> Result<()> {
        self.set_adc_input(input)?;
        self.write_reg(REG_ADCPOWER, ADC_POWER_ON)
    }

    pub fn disable_adc(&mut self) -> Result<()> {
        self.write_reg(REG_ADCPOWER, ADC_POWER_OFF)
    }

    pub fn set_adc_input(&mut self, input: AdcInput) -> Result<()> {
        let old = self.cached_reg(REG_ADCCONTROL2)?;
        self.write_reg(REG_ADCCONTROL2, (old & 0x0F) | input.bits())
    }

    pub fn set_mixer_inputs(&mut self, left: MixerInput, right: MixerInput) -> Result<()> {
        let val = (left.code() << DACCONTROL16_LMIX_SHIFT)
            | (right.code() << DACCONTROL16_RMIX_SHIFT);
        self.write_reg(REG_DACCONTROL16, val)
    }

    pub fn set_mixer_dac_source(&mut self, left: bool, right: bool) -> Result<()> {
        self.update_bits(
            REG_DACCONTROL17,
            DACCONTROL17_LD2LO,
            if left { DACCONTROL17_LD2LO } else { 0 },
        )?;
        self.update_bits(
            REG_DACCONTROL20,
            DACCONTROL20_RD2RO,
            if right { DACCONTROL20_RD2RO } else { 0 },
        )
    }

    pub fn set_mixer_bypass(&mut self, left: bool, right: bool) -> Result<()> {
        self.update_bits(
            REG_DACCONTROL17,
            DACCONTROL17_LI2LO,
            if left { DACCONTROL17_LI2LO } else { 0 },
        )?;
        self.update_bits(
            REG_DACCONTROL20,
            DACCONTROL20_RI2RO,
            if right { DACCONTROL20_RI2RO } else { 0 },
        )
    }

    pub fn set_dac_volume_steps(&mut self, left: u8, right: u8) -> Result<()> {
        if left > DAC_VOLUME_MAX || right > DAC_VOLUME_MAX {
            return Err("es8388: dac volume out of range");
        }
        self.write_reg(REG_DACCONTROL4, left)?;
        self.write_reg(REG_DACCONTROL5, right)
    }

    pub fn set_volume_percent(&mut self, left: u8, right: u8) -> Result<()> {
        let l = volume_percent_to_steps(left)?;
        let r = volume_percent_to_steps(right)?;
        self.set_dac_volume_steps(l, r)
    }

    pub fn set_mute(&mut self, muted: bool) -> Result<()> {
        self.update_bits(
            REG_DACCONTROL3,
            DACCONTROL3_MUTE,
            if muted { DACCONTROL3_MUTE } else { 0 },
        )
    }

    pub fn is_muted(&self) -> bool {
        self.regs[REG_DACCONTROL3 as usize] & DACCONTROL3_MUTE != 0
    }

    pub fn set_output_volume(&mut self, channel: DacOutputChannel, steps: u8) -> Result<()> {
        if steps > OUTPUT_VOLUME_MAX {
            return Err("es8388: output volume out of range");
        }
        self.write_reg(channel.reg(), steps)
    }

    pub fn set_adc_pga_steps(&mut self, left: u8, right: u8) -> Result<()> {
        if left > ADC_PGA_MAX_STEPS || right > ADC_PGA_MAX_STEPS {
            return Err("es8388: adc pga gain out of range");
        }
        self.write_reg(REG_ADCCONTROL1, (left << 4) | (right & 0x0F))
    }

    pub fn set_adc_volume_steps(&mut self, left: u8, right: u8) -> Result<()> {
        if left > ADC_VOLUME_MAX || right > ADC_VOLUME_MAX {
            return Err("es8388: adc volume out of range");
        }
        self.write_reg(REG_ADCCONTROL8, left)?;
        self.write_reg(REG_ADCCONTROL9, right)
    }

    pub fn apply_pcm_format(&mut self, format: PcmFormat) -> Result<()> {
        let format = PcmFormat::new(format.sample_rate, format.channels, format.bit_depth)?;
        if format.channels != 1 && format.channels != 2 {
            return Err("es8388: only mono or stereo PCM");
        }
        let word_length = WordLength::from_bits(format.bit_depth)?;
        self.set_sample_rate(format.sample_rate)?;
        self.set_word_length(word_length)
    }

    pub fn apply_audio_settings(&mut self, settings: &AudioSettings) -> Result<()> {
        self.apply_pcm_format(settings.format)?;
        self.set_volume_percent(settings.volume_left, settings.volume_right)?;
        self.set_mute(settings.muted)
    }
}

pub struct Es8388AudioBackend<D: AudioDmaBackend, B: I2cBus> {
    dma: D,
    codec: Es8388<B>,
    active_format: Option<PcmFormat>,
}

impl<D: AudioDmaBackend, B: I2cBus> Es8388AudioBackend<D, B> {
    pub fn new(dma: D, codec: Es8388<B>) -> Self {
        Self {
            dma,
            codec,
            active_format: None,
        }
    }

    pub fn codec(&self) -> &Es8388<B> {
        &self.codec
    }

    pub fn codec_mut(&mut self) -> &mut Es8388<B> {
        &mut self.codec
    }

    pub fn dma(&self) -> &D {
        &self.dma
    }

    pub fn dma_mut(&mut self) -> &mut D {
        &mut self.dma
    }

    pub fn apply_settings(&mut self, settings: &AudioSettings) -> Result<()> {
        self.codec.apply_audio_settings(settings)
    }

    pub fn into_parts(self) -> (D, Es8388<B>) {
        (self.dma, self.codec)
    }

    fn sync_format(&mut self, format: PcmFormat) -> Result<()> {
        if self.active_format != Some(format) {
            self.codec.apply_pcm_format(format)?;
            self.active_format = Some(format);
        }
        Ok(())
    }
}

impl<D: AudioDmaBackend, B: I2cBus> AudioDmaBackend for Es8388AudioBackend<D, B> {
    fn service(&mut self, pcm: DmaWindow<'_>, format: PcmFormat) -> Result<DmaProgress> {
        self.sync_format(format)?;
        self.dma.service(pcm, format)
    }

    fn capture(&mut self, buf: &mut [u8], format: PcmFormat) -> Result<u64> {
        self.sync_format(format)?;
        self.dma.capture(buf, format)
    }
}
