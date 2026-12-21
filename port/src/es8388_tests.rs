//! Mock I2C/MMIO tests for the Everest ES8388 codec driver.

use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::vec::Vec;

use crate::Result;
use crate::devaudio::{
    AudioDmaBackend, AudioSettings, DmaProgress, DmaWindow, PcmFormat,
};
use crate::es8388::*;
use crate::k1_aux as k1;
use crate::rk3588_aux as rk;

#[derive(Debug, Clone, PartialEq, Eq)]
struct WireWrite {
    addr: u8,
    bytes: Vec<u8>,
}

struct MockI2c {
    regs: RefCell<BTreeMap<u8, u8>>,
    writes: RefCell<Vec<WireWrite>>,
    reads: RefCell<Vec<(u8, u8)>>,
    fail_writes: Cell<bool>,
    fail_reads: Cell<bool>,
}

impl MockI2c {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            writes: RefCell::new(Vec::new()),
            reads: RefCell::new(Vec::new()),
            fail_writes: Cell::new(false),
            fail_reads: Cell::new(false),
        }
    }

    fn reg(&self, reg: u8) -> u8 {
        self.regs.borrow().get(&reg).copied().unwrap_or(0)
    }

    fn set_reg(&self, reg: u8, val: u8) {
        self.regs.borrow_mut().insert(reg, val);
    }

    fn writes(&self) -> Vec<(u8, u8, u8)> {
        self.writes
            .borrow()
            .iter()
            .filter(|w| w.bytes.len() >= 2)
            .map(|w| (w.addr, w.bytes[0], w.bytes[1]))
            .collect()
    }

    fn raw_writes(&self) -> Vec<WireWrite> {
        self.writes.borrow().clone()
    }

    fn write_count(&self) -> usize {
        self.writes.borrow().len()
    }

    fn clear_log(&self) {
        self.writes.borrow_mut().clear();
        self.reads.borrow_mut().clear();
    }
}

impl I2cBus for MockI2c {
    fn write(&self, addr7: u8, data: &[u8]) -> Result<()> {
        if self.fail_writes.get() {
            return Err("mock i2c: write nak");
        }
        self.writes
            .borrow_mut()
            .push(WireWrite { addr: addr7, bytes: data.to_vec() });
        if data.len() >= 2 {
            self.regs.borrow_mut().insert(data[0], data[1]);
        }
        Ok(())
    }

    fn write_read(&self, addr7: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
        if self.fail_reads.get() {
            return Err("mock i2c: read nak");
        }
        if tx.len() != 1 {
            return Err("mock i2c: read expects one register byte");
        }
        let val = self.reg(tx[0]);
        for b in rx.iter_mut() {
            *b = val;
        }
        self.reads.borrow_mut().push((addr7, tx[0]));
        Ok(())
    }
}

fn assert_sequence(writes: &[(u8, u8, u8)], expected: &[(u8, u8)]) {
    let mut pos = 0usize;
    for &(reg, val) in expected {
        let rel = writes[pos..]
            .iter()
            .position(|&(_, r, v)| r == reg && v == val)
            .unwrap_or_else(|| {
                panic!("missing ordered write {reg:#04x}={val:#04x} after {pos}; log={writes:?}")
            });
        pos += rel + 1;
    }
}

#[test]
fn address_variants_and_wire_framing() {
    assert_eq!(ES8388_ADDR_0X10, 0x10);
    assert_eq!(ES8388_ADDR_0X11, 0x11);
    assert_eq!(ES8388_ADDR_PRIMARY, 0x10);
    assert_eq!(ES8388_ADDR_SECONDARY, 0x11);
    assert_eq!(ES8388_OPI5PRO_I2C3_ADDR, 0x11);
    assert_eq!(ES8388_OPI_RV2_I2C_ADDR, 0x10);
    assert_eq!(validate_address(0x10), Ok(()));
    assert_eq!(validate_address(0x11), Ok(()));
    assert_eq!(
        validate_address(0x12),
        Err("es8388: unsupported i2c address")
    );
    assert_eq!(
        validate_address(0x00),
        Err("es8388: unsupported i2c address")
    );

    let bus = MockI2c::new();
    let mut primary = Es8388::primary(&bus).unwrap();
    assert_eq!(primary.address(), 0x10);
    assert_eq!(primary.mclk_hz(), DEFAULT_MCLK_HZ);
    primary.write_reg(REG_DACCONTROL4, 0x12).unwrap();
    assert_eq!(
        bus.raw_writes(),
        vec![WireWrite { addr: 0x10, bytes: vec![REG_DACCONTROL4, 0x12] }]
    );

    let mut secondary = Es8388::secondary(&bus).unwrap();
    assert_eq!(secondary.address(), 0x11);
    secondary.write_reg(REG_DACCONTROL5, 0x34).unwrap();
    assert_eq!(
        bus.raw_writes().last(),
        Some(&WireWrite { addr: 0x11, bytes: vec![REG_DACCONTROL5, 0x34] })
    );

    let mut explicit = Es8388::new(&bus, ES8388_OPI5PRO_I2C3_ADDR).unwrap();
    explicit.set_mute(true).unwrap();
    assert_eq!(
        bus.raw_writes().last(),
        Some(&WireWrite {
            addr: 0x11,
            bytes: vec![REG_DACCONTROL3, DACCONTROL3_MUTE],
        })
    );

    assert_eq!(
        Es8388::new(&bus, 0x12).err(),
        Some("es8388: unsupported i2c address")
    );
    assert_eq!(
        Es8388::with_mclk(&bus, 0x10, 0).err(),
        Some("es8388: zero mclk")
    );
}

#[test]
fn reset_and_default_init_sequence() {
    let bus = MockI2c::new();
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    let config = CodecConfig::default();
    assert_eq!(codec.init(&config), Ok(()));

    let writes = bus.writes();
    assert!(writes.iter().all(|&(addr, _, _)| addr == 0x10));
    assert_eq!(writes[0], (0x10, REG_CONTROL1, CONTROL1_RESET));
    assert_eq!(writes[1], (0x10, REG_CONTROL1, 0x00));
    assert_sequence(
        &writes,
        &[
            (REG_DACCONTROL3, DACCONTROL3_MUTE),
            (REG_CONTROL2, 0x50),
            (REG_CHIPPOWER, 0x00),
            (REG_MASTERMODE, 0x00),
            (REG_DACPOWER, DACPOWER_ALL_OFF),
            (REG_CONTROL1, 0x12),
            (REG_DACCONTROL1, 0x18),
            (REG_DACCONTROL2, 0x02),
            (REG_ADCCONTROL4, 0x0C),
            (REG_ADCCONTROL5, 0x02),
            (REG_DACCONTROL16, 0x00),
            (REG_DACCONTROL17, 0x90),
            (REG_DACCONTROL20, 0x90),
            (REG_DACCONTROL21, 0x80),
            (REG_DACCONTROL23, 0x00),
            (REG_DACCONTROL24, OUTPUT_VOLUME_0DB),
            (REG_DACCONTROL25, OUTPUT_VOLUME_0DB),
            (REG_DACCONTROL26, OUTPUT_VOLUME_0DB),
            (REG_DACCONTROL27, OUTPUT_VOLUME_0DB),
            (REG_DACCONTROL4, 0x00),
            (REG_DACCONTROL5, 0x00),
            (REG_DACPOWER, 0x3C),
            (REG_ADCPOWER, ADC_POWER_OFF),
            (REG_ADCCONTROL1, 0x00),
            (REG_ADCCONTROL2, 0x00),
            (REG_ADCCONTROL3, 0x02),
            (REG_ADCCONTROL8, 0x00),
            (REG_ADCCONTROL9, 0x00),
            (REG_ADCCONTROL10, 0xE2),
            (REG_ADCCONTROL11, 0xA0),
            (REG_ADCCONTROL12, 0x12),
            (REG_ADCCONTROL13, 0x06),
            (REG_ADCCONTROL14, 0xC3),
            (REG_ADCPOWER, ADC_POWER_ON),
            (REG_CHIPPOWER, 0xF0),
            (REG_CHIPPOWER, 0x00),
            (REG_DACCONTROL3, DACCONTROL3_SOFT_RAMP),
        ],
    );
    assert_eq!(codec.cached_reg(REG_MASTERMODE), Ok(0x00));
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x18));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x0C));
    assert_eq!(codec.cached_reg(REG_DACCONTROL2), Ok(0x02));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL5), Ok(0x02));
    assert_eq!(codec.cached_reg(REG_DACPOWER), Ok(0x3C));
    assert_eq!(codec.cached_reg(REG_ADCPOWER), Ok(ADC_POWER_ON));
    assert_eq!(codec.cached_reg(REG_DACCONTROL3), Ok(DACCONTROL3_SOFT_RAMP));
    assert!(!codec.is_muted());
    assert_eq!(bus.reg(REG_DACPOWER), 0x3C);
    assert_eq!(bus.reg(REG_ADCPOWER), ADC_POWER_ON);
    assert_eq!(bus.reg(REG_CONTROL1), 0x12);
}

#[test]
fn init_custom_master_config_and_validation() {
    let bus = MockI2c::new();
    let mut codec = Es8388::with_mclk(&bus, 0x11, 24_576_000).unwrap();
    let config = CodecConfig {
        i2s: I2sConfig {
            role: I2sRole::Master,
            word_length: WordLength::Bits24,
            format: I2sFormat::LeftJustified,
            sample_rate_hz: 96_000,
            mclk_div2: true,
            bclk_inv: true,
            bclk_div: 5,
        },
        dac_outputs: DacOutputs::LINE1,
        adc_input: AdcInput::Line2,
        adc_enabled: false,
        dac_volume_left: 0x10,
        dac_volume_right: 0x20,
        adc_pga_left: 3,
        adc_pga_right: 4,
        output_volume: 0x1F,
        muted: true,
    };
    assert_eq!(codec.init(&config), Ok(()));

    assert_eq!(codec.cached_reg(REG_MASTERMODE), Ok(0xE5));
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x02));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x01));
    assert_eq!(codec.cached_reg(REG_DACCONTROL2), Ok(0x22));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL5), Ok(0x22));
    assert_eq!(codec.cached_reg(REG_DACPOWER), Ok(0x30));
    assert_eq!(codec.cached_reg(REG_ADCPOWER), Ok(ADC_POWER_OFF));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL1), Ok(0x34));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL2), Ok(0x50));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x10));
    assert_eq!(codec.cached_reg(REG_DACCONTROL5), Ok(0x20));
    assert_eq!(codec.cached_reg(REG_DACCONTROL24), Ok(0x1F));
    assert_eq!(codec.cached_reg(REG_DACCONTROL27), Ok(0x1F));
    assert_eq!(codec.cached_reg(REG_DACCONTROL3), Ok(DACCONTROL3_MUTE));
    assert!(codec.is_muted());

    let busy = MockI2c::new();
    let mut bad = Es8388::new(&busy, 0x10).unwrap();
    let invalid = [
        CodecConfig { dac_volume_left: 0xC1, ..CodecConfig::default() },
        CodecConfig { dac_volume_right: 0xC1, ..CodecConfig::default() },
        CodecConfig { adc_pga_left: 9, ..CodecConfig::default() },
        CodecConfig { adc_pga_right: 9, ..CodecConfig::default() },
        CodecConfig { output_volume: 0x22, ..CodecConfig::default() },
        CodecConfig {
            i2s: I2sConfig { bclk_div: 0x20, ..I2sConfig::default() },
            ..CodecConfig::default()
        },
        CodecConfig {
            i2s: I2sConfig { sample_rate_hz: 192_000, ..I2sConfig::default() },
            ..CodecConfig::default()
        },
    ];
    for cfg in invalid {
        assert!(bad.init(&cfg).is_err());
    }
    assert_eq!(busy.write_count(), 0);
}

#[test]
fn clocking_sample_rates_and_word_formats() {
    assert_eq!(fs_ratio_code(0, 48_000), Err("es8388: zero clock rate"));
    assert_eq!(fs_ratio_code(12_288_000, 0), Err("es8388: zero clock rate"));
    assert_eq!(
        fs_ratio_code(12_288_000, 192_000),
        Err("es8388: unsupported sample rate")
    );
    assert_eq!(
        fs_ratio_code(12_288_000, 44_100),
        Err("es8388: unsupported mclk/fs ratio")
    );
    assert_eq!(
        fs_ratio_code(15_000_000, 48_000),
        Err("es8388: unsupported mclk/fs ratio")
    );
    assert_eq!(
        fs_ratio_code(13_000_000, 48_000),
        Err("es8388: unsupported mclk/fs ratio")
    );

    assert_eq!(fs_ratio_code(12_288_000, 8_000), Ok(0b01010));
    assert_eq!(fs_ratio_code(12_288_000, 12_000), Ok(0b00111));
    assert_eq!(fs_ratio_code(12_288_000, 16_000), Ok(0b00110));
    assert_eq!(fs_ratio_code(12_288_000, 24_000), Ok(0b00100));
    assert_eq!(fs_ratio_code(12_288_000, 32_000), Ok(0b00011));
    assert_eq!(fs_ratio_code(12_288_000, 48_000), Ok(0b00010));
    assert_eq!(fs_ratio_code(12_288_000, 64_000), Ok(0b00001));
    assert_eq!(fs_ratio_code(12_288_000, 96_000), Ok(0b00000));
    assert_eq!(fs_ratio_code(11_289_600, 11_025), Ok(0b00111));
    assert_eq!(fs_ratio_code(11_289_600, 22_050), Ok(0b00100));
    assert_eq!(fs_ratio_code(11_289_600, 44_100), Ok(0b00010));
    assert_eq!(fs_ratio_code(11_289_600, 88_200), Ok(0b00000));
    assert_eq!(fs_ratio_code(12_000_000, 48_000), Ok(0b10010));
    assert_eq!(fs_ratio_code(24_000_000, 16_000), Ok(0b11011));

    assert_eq!(fs_control_value(12_288_000, 48_000), Ok(0x02));
    assert_eq!(fs_control_value(12_288_000, 96_000), Ok(0x20));
    assert_eq!(fs_control_value(24_576_000, 96_000), Ok(0x22));
    assert_eq!(fs_control_value(11_289_600, 44_100), Ok(0x02));
    assert_eq!(fs_control_value(11_289_600, 88_200), Ok(0x20));
    assert!(!is_double_speed(48_000));
    assert!(is_double_speed(64_000));
    assert!(is_double_speed(96_000));
    assert!(is_supported_sample_rate(44_100));
    assert!(!is_supported_sample_rate(48_001));

    assert_eq!(WordLength::Bits16.bits(), 16);
    assert_eq!(WordLength::Bits18.bits(), 18);
    assert_eq!(WordLength::Bits20.bits(), 20);
    assert_eq!(WordLength::Bits24.bits(), 24);
    assert_eq!(WordLength::Bits32.bits(), 32);
    assert_eq!(WordLength::Bits24.code(), 0);
    assert_eq!(WordLength::Bits20.code(), 1);
    assert_eq!(WordLength::Bits18.code(), 2);
    assert_eq!(WordLength::Bits16.code(), 3);
    assert_eq!(WordLength::Bits32.code(), 4);
    assert_eq!(WordLength::from_bits(24), Ok(WordLength::Bits24));
    assert_eq!(
        WordLength::from_bits(17),
        Err("es8388: unsupported word length")
    );
    assert_eq!(I2sFormat::I2s.code(), 0);
    assert_eq!(I2sFormat::LeftJustified.code(), 1);
    assert_eq!(I2sFormat::RightJustified.code(), 2);
    assert_eq!(I2sFormat::DspPcm.code(), 3);
    assert_eq!(dac_control1_value(WordLength::Bits16, I2sFormat::I2s), 0x18);
    assert_eq!(
        dac_control1_value(WordLength::Bits24, I2sFormat::LeftJustified),
        0x02
    );
    assert_eq!(adc_control4_value(WordLength::Bits16, I2sFormat::I2s), 0x0C);
    assert_eq!(
        adc_control4_value(WordLength::Bits32, I2sFormat::DspPcm),
        0x13
    );

    let bus = MockI2c::new();
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    let cfg = I2sConfig::default();
    assert_eq!(codec.configure_i2s(&cfg), Ok(()));
    assert_eq!(
        bus.writes(),
        vec![
            (0x10, REG_MASTERMODE, 0x00),
            (0x10, REG_DACCONTROL1, 0x18),
            (0x10, REG_ADCCONTROL4, 0x0C),
            (0x10, REG_DACCONTROL2, 0x02),
            (0x10, REG_ADCCONTROL5, 0x02),
        ]
    );

    bus.clear_log();
    let master = I2sConfig {
        role: I2sRole::Master,
        word_length: WordLength::Bits24,
        format: I2sFormat::RightJustified,
        sample_rate_hz: 96_000,
        mclk_div2: false,
        bclk_inv: false,
        bclk_div: 3,
    };
    assert_eq!(codec.configure_i2s(&master), Ok(()));
    assert_eq!(codec.cached_reg(REG_MASTERMODE), Ok(0x83));
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x04));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x02));
    assert_eq!(codec.cached_reg(REG_DACCONTROL2), Ok(0x20));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL5), Ok(0x20));

    codec.write_reg(REG_MASTERMODE, 0x85).unwrap();
    codec.set_i2s_role(I2sRole::Master).unwrap();
    assert_eq!(codec.cached_reg(REG_MASTERMODE), Ok(0x85));
    codec.set_i2s_role(I2sRole::Slave).unwrap();
    assert_eq!(codec.cached_reg(REG_MASTERMODE), Ok(0x05));

    codec.write_reg(REG_DACCONTROL2, 0xC0).unwrap();
    codec.write_reg(REG_ADCCONTROL5, 0x80).unwrap();
    codec.set_sample_rate(48_000).unwrap();
    assert_eq!(codec.cached_reg(REG_DACCONTROL2), Ok(0xC2));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL5), Ok(0x82));
    codec.set_sample_rate(96_000).unwrap();
    assert_eq!(codec.cached_reg(REG_DACCONTROL2), Ok(0xE0));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL5), Ok(0xA0));

    codec.write_reg(REG_DACCONTROL1, 0x02).unwrap();
    codec.write_reg(REG_ADCCONTROL4, 0x01).unwrap();
    codec.set_word_length(WordLength::Bits16).unwrap();
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x1A));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x0D));
    codec.set_i2s_format(I2sFormat::LeftJustified).unwrap();
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x1A));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x0D));
    codec.set_i2s_format(I2sFormat::DspPcm).unwrap();
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x1E));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x0F));

    let mut bad = I2sConfig { bclk_div: 0x20, ..I2sConfig::default() };
    assert_eq!(
        codec.configure_i2s(&bad),
        Err("es8388: bclk divider out of range")
    );
    bad = I2sConfig { sample_rate_hz: 192_000, ..I2sConfig::default() };
    assert!(codec.configure_i2s(&bad).is_err());
}

#[test]
fn dac_adc_routing_and_mixer_controls() {
    let bus = MockI2c::new();
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    bus.clear_log();

    assert_eq!(DacOutputs::LOUT1.bits(), DACPOWER_LOUT1);
    assert_eq!(DacOutputs::ROUT1.bits(), DACPOWER_ROUT1);
    assert_eq!(DacOutputs::LOUT2.bits(), DACPOWER_LOUT2);
    assert_eq!(DacOutputs::ROUT2.bits(), DACPOWER_ROUT2);
    assert_eq!(DacOutputs::LINE1.bits(), 0x30);
    assert_eq!(DacOutputs::LINE2.bits(), 0x0C);
    assert_eq!(DacOutputs::BOTH.bits(), 0x3C);
    assert!((DacOutputs::LOUT1 | DacOutputs::ROUT2).contains(DacOutputs::LOUT1));
    assert!(!(DacOutputs::LOUT1 | DacOutputs::ROUT2).contains(DacOutputs::LINE1));
    assert!((DacOutputs::LOUT1 | DacOutputs::ROUT1).contains(DacOutputs::LINE1));

    for outputs in [
        DacOutputs::LOUT1,
        DacOutputs::ROUT1,
        DacOutputs::LOUT2,
        DacOutputs::ROUT2,
        DacOutputs::LINE1,
        DacOutputs::LINE2,
        DacOutputs::BOTH,
    ] {
        assert_eq!(codec.set_dac_outputs(outputs), Ok(()));
        assert_eq!(codec.cached_reg(REG_DACPOWER), Ok(outputs.bits()));
    }
    assert_eq!(codec.set_dac_outputs(DacOutputs::NONE), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACPOWER), Ok(DACPOWER_ALL_OFF));
    assert_eq!(codec.enable_dac(DacOutputs::LINE2), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACPOWER), Ok(0x0C));
    assert_eq!(codec.disable_dac(), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACPOWER), Ok(DACPOWER_ALL_OFF));

    for (input, bits) in [
        (AdcInput::Line1, 0x00),
        (AdcInput::Line2, 0x50),
        (AdcInput::Differential, 0xF0),
    ] {
        assert_eq!(codec.set_adc_input(input), Ok(()));
        assert_eq!(codec.cached_reg(REG_ADCCONTROL2), Ok(bits));
    }
    codec.write_reg(REG_ADCCONTROL2, 0x0F).unwrap();
    codec.set_adc_input(AdcInput::Line2).unwrap();
    assert_eq!(codec.cached_reg(REG_ADCCONTROL2), Ok(0x5F));
    assert_eq!(codec.enable_adc(AdcInput::Line1), Ok(()));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL2), Ok(0x0F));
    assert_eq!(codec.cached_reg(REG_ADCPOWER), Ok(ADC_POWER_ON));
    assert_eq!(codec.disable_adc(), Ok(()));
    assert_eq!(codec.cached_reg(REG_ADCPOWER), Ok(ADC_POWER_OFF));

    assert_eq!(codec.set_mixer_inputs(MixerInput::Line2, MixerInput::Adc), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL16), Ok(0x0B));
    assert_eq!(codec.set_mixer_inputs(MixerInput::Adc, MixerInput::Line1), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL16), Ok(0x18));
    assert_eq!(codec.set_mixer_inputs(MixerInput::Line1, MixerInput::Line2), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL16), Ok(0x01));

    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    assert_eq!(codec.set_mixer_dac_source(false, false), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL17), Ok(0x10));
    assert_eq!(codec.cached_reg(REG_DACCONTROL20), Ok(0x10));
    assert_eq!(codec.set_mixer_dac_source(true, true), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL17), Ok(0x90));
    assert_eq!(codec.cached_reg(REG_DACCONTROL20), Ok(0x90));
    assert_eq!(codec.set_mixer_bypass(true, false), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL17), Ok(0xD0));
    assert_eq!(codec.cached_reg(REG_DACCONTROL20), Ok(0x90));
    assert_eq!(codec.set_mixer_bypass(false, true), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL17), Ok(0x90));
    assert_eq!(codec.cached_reg(REG_DACCONTROL20), Ok(0xD0));

    assert_eq!(codec.set_adc_pga_steps(8, 0), Ok(()));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL1), Ok(0x80));
    assert_eq!(codec.set_adc_pga_steps(3, 4), Ok(()));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL1), Ok(0x34));
    assert_eq!(
        codec.set_adc_pga_steps(9, 0),
        Err("es8388: adc pga gain out of range")
    );
    assert_eq!(codec.set_adc_volume_steps(0x10, 0x20), Ok(()));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL8), Ok(0x10));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL9), Ok(0x20));
    assert_eq!(
        codec.set_adc_volume_steps(0xC1, 0),
        Err("es8388: adc volume out of range")
    );
}

#[test]
fn volume_percent_mute_and_output_volume() {
    assert_eq!(volume_percent_to_steps(100), Ok(0));
    assert_eq!(volume_percent_to_steps(50), Ok(0x60));
    assert_eq!(volume_percent_to_steps(80), Ok(0x26));
    assert_eq!(volume_percent_to_steps(0), Ok(DAC_VOLUME_MAX));
    assert_eq!(
        volume_percent_to_steps(101),
        Err("es8388: volume percent out of range")
    );

    let bus = MockI2c::new();
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    bus.clear_log();

    assert_eq!(codec.set_dac_volume_steps(0x00, DAC_VOLUME_MAX), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x00));
    assert_eq!(codec.cached_reg(REG_DACCONTROL5), Ok(0xC0));
    assert_eq!(
        bus.writes(),
        vec![
            (0x10, REG_DACCONTROL4, 0x00),
            (0x10, REG_DACCONTROL5, 0xC0),
        ]
    );
    assert_eq!(
        codec.set_dac_volume_steps(0xC1, 0),
        Err("es8388: dac volume out of range")
    );
    assert_eq!(
        codec.set_dac_volume_steps(0, 0xC1),
        Err("es8388: dac volume out of range")
    );
    assert_eq!(codec.set_volume_percent(100, 50), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x00));
    assert_eq!(codec.cached_reg(REG_DACCONTROL5), Ok(0x60));
    assert_eq!(
        codec.set_volume_percent(101, 0),
        Err("es8388: volume percent out of range")
    );

    assert!(!codec.is_muted());
    assert_eq!(codec.set_mute(true), Ok(()));
    assert!(codec.is_muted());
    assert_eq!(
        codec.cached_reg(REG_DACCONTROL3),
        Ok(DACCONTROL3_SOFT_RAMP | DACCONTROL3_MUTE)
    );
    assert_eq!(
        bus.writes().last(),
        Some(&(
            0x10,
            REG_DACCONTROL3,
            DACCONTROL3_SOFT_RAMP | DACCONTROL3_MUTE
        ))
    );
    assert_eq!(codec.set_mute(false), Ok(()));
    assert!(!codec.is_muted());
    assert_eq!(codec.cached_reg(REG_DACCONTROL3), Ok(DACCONTROL3_SOFT_RAMP));

    codec.write_reg(REG_DACCONTROL3, 0x60).unwrap();
    assert_eq!(codec.set_mute(true), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL3), Ok(0x64));
    assert_eq!(codec.set_mute(false), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL3), Ok(0x60));

    for (channel, reg) in [
        (DacOutputChannel::Lout1, REG_DACCONTROL24),
        (DacOutputChannel::Rout1, REG_DACCONTROL25),
        (DacOutputChannel::Lout2, REG_DACCONTROL26),
        (DacOutputChannel::Rout2, REG_DACCONTROL27),
    ] {
        assert_eq!(channel.reg(), reg);
        assert_eq!(codec.set_output_volume(channel, OUTPUT_VOLUME_MAX), Ok(()));
        assert_eq!(codec.cached_reg(reg), Ok(OUTPUT_VOLUME_MAX));
        assert_eq!(codec.set_output_volume(channel, OUTPUT_VOLUME_0DB), Ok(()));
        assert_eq!(codec.cached_reg(reg), Ok(OUTPUT_VOLUME_0DB));
    }
    assert_eq!(
        codec.set_output_volume(DacOutputChannel::Lout1, 0x22),
        Err("es8388: output volume out of range")
    );
}

#[test]
fn devaudio_format_and_settings_integration() {
    let bus = MockI2c::new();
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    bus.clear_log();

    let pcm = PcmFormat::new(48_000, 2, 16).unwrap();
    assert_eq!(codec.apply_pcm_format(pcm), Ok(()));
    assert_eq!(
        bus.writes(),
        vec![
            (0x10, REG_DACCONTROL2, 0x02),
            (0x10, REG_ADCCONTROL5, 0x02),
            (0x10, REG_DACCONTROL1, 0x18),
            (0x10, REG_ADCCONTROL4, 0x0C),
        ]
    );

    let pcm24 = PcmFormat::new(48_000, 2, 24).unwrap();
    assert_eq!(codec.apply_pcm_format(pcm24), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x00));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL4), Ok(0x00));

    let pcm441 = PcmFormat::new(44_100, 2, 16).unwrap();
    assert_eq!(
        codec.apply_pcm_format(pcm441),
        Err("es8388: unsupported mclk/fs ratio")
    );
    assert_eq!(codec.set_mclk(11_289_600), Ok(()));
    assert_eq!(codec.apply_pcm_format(pcm441), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL2), Ok(0x02));
    assert_eq!(codec.cached_reg(REG_ADCCONTROL5), Ok(0x02));

    let surround = PcmFormat::new(48_000, 6, 16).unwrap();
    assert_eq!(
        codec.apply_pcm_format(surround),
        Err("es8388: only mono or stereo PCM")
    );
    let bad_bits = PcmFormat { sample_rate: 48_000, channels: 2, bit_depth: 20 };
    assert_eq!(
        codec.apply_pcm_format(bad_bits),
        Err("devaudio: bit depth must be 16 or 24")
    );
    assert_eq!(codec.set_mclk(12_288_000), Ok(()));
    let mono = PcmFormat::new(48_000, 1, 24).unwrap();
    assert_eq!(codec.apply_pcm_format(mono), Ok(()));

    let settings = AudioSettings::default();
    bus.clear_log();
    assert_eq!(codec.apply_audio_settings(&settings), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x26));
    assert_eq!(codec.cached_reg(REG_DACCONTROL5), Ok(0x26));
    assert_eq!(codec.cached_reg(REG_DACCONTROL3), Ok(DACCONTROL3_SOFT_RAMP));
    assert!(!codec.is_muted());

    let muted = AudioSettings {
        format: PcmFormat::new(48_000, 2, 24).unwrap(),
        volume_left: 0,
        volume_right: 100,
        muted: true,
    };
    assert_eq!(codec.apply_audio_settings(&muted), Ok(()));
    assert_eq!(codec.cached_reg(REG_DACCONTROL1), Ok(0x00));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0xC0));
    assert_eq!(codec.cached_reg(REG_DACCONTROL5), Ok(0x00));
    assert!(codec.is_muted());
    assert_eq!(
        codec.cached_reg(REG_DACCONTROL3),
        Ok(DACCONTROL3_SOFT_RAMP | DACCONTROL3_MUTE)
    );

    let bad = AudioSettings { volume_left: 101, ..AudioSettings::default() };
    assert_eq!(
        codec.apply_audio_settings(&bad),
        Err("es8388: volume percent out of range")
    );
}

struct MockDma {
    service_calls: Cell<u32>,
    capture_calls: Cell<u32>,
    last_format: RefCell<Option<PcmFormat>>,
    last_window_bytes: Cell<usize>,
    progress: DmaProgress,
}

impl MockDma {
    fn new() -> Self {
        Self {
            service_calls: Cell::new(0),
            capture_calls: Cell::new(0),
            last_format: RefCell::new(None),
            last_window_bytes: Cell::new(0),
            progress: DmaProgress {
                consumed_frames: 1,
                starved_frames: 0,
                hw_time_ns: 1_234_567,
                drift_ppb: -3,
            },
        }
    }
}

impl AudioDmaBackend for MockDma {
    fn service(&mut self, pcm: DmaWindow<'_>, format: PcmFormat) -> Result<DmaProgress> {
        self.service_calls.set(self.service_calls.get() + 1);
        self.last_format.replace(Some(format));
        self.last_window_bytes
            .set(pcm.head.len() + pcm.tail.len());
        Ok(self.progress)
    }

    fn capture(&mut self, buf: &mut [u8], format: PcmFormat) -> Result<u64> {
        self.capture_calls.set(self.capture_calls.get() + 1);
        self.last_format.replace(Some(format));
        for (i, b) in buf.iter_mut().enumerate() {
            *b = 0x80 + i as u8;
        }
        Ok(buf.len() as u64)
    }
}

#[test]
fn devaudio_dma_backend_trait_behavior() {
    let bus = MockI2c::new();
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    let mut backend = Es8388AudioBackend::new(MockDma::new(), codec);
    assert_eq!(backend.codec().address(), 0x10);

    let settings = AudioSettings::default();
    assert_eq!(backend.apply_settings(&settings), Ok(()));
    assert_eq!(backend.codec().cached_reg(REG_DACCONTROL4), Ok(0x26));
    assert!(!backend.codec().is_muted());

    bus.clear_log();
    let pcm = PcmFormat::new(48_000, 2, 16).unwrap();
    let head = [0u8; 4];
    let tail = [0u8; 2];
    let progress = backend
        .service(DmaWindow::new(&head, &tail), pcm)
        .unwrap();
    assert_eq!(progress.consumed_frames, 1);
    assert_eq!(progress.hw_time_ns, 1_234_567);
    assert_eq!(progress.drift_ppb, -3);
    assert_eq!(backend.dma().service_calls.get(), 1);
    assert_eq!(*backend.dma().last_format.borrow(), Some(pcm));
    assert_eq!(backend.dma().last_window_bytes.get(), 6);
    assert_eq!(bus.write_count(), 4);

    bus.clear_log();
    assert_eq!(
        backend.service(DmaWindow::new(&head, &tail), pcm),
        Ok(progress)
    );
    assert_eq!(backend.dma().service_calls.get(), 2);
    assert_eq!(bus.write_count(), 0);

    let pcm24 = PcmFormat::new(48_000, 2, 24).unwrap();
    assert_eq!(backend.service(DmaWindow::new(&[], &[]), pcm24), Ok(progress));
    assert_eq!(backend.dma().service_calls.get(), 3);
    assert_eq!(bus.write_count(), 4);
    assert_eq!(backend.codec().cached_reg(REG_DACCONTROL1), Ok(0x00));
    assert_eq!(backend.codec().cached_reg(REG_ADCCONTROL4), Ok(0x00));

    bus.clear_log();
    let mut capture = [0u8; 4];
    assert_eq!(backend.capture(&mut capture, pcm24), Ok(4));
    assert_eq!(capture, [0x80, 0x81, 0x82, 0x83]);
    assert_eq!(backend.dma().capture_calls.get(), 1);
    assert_eq!(bus.write_count(), 0);

    let pcm16 = PcmFormat::new(44_100, 2, 16).unwrap();
    assert_eq!(
        backend.capture(&mut capture, pcm16),
        Err("es8388: unsupported mclk/fs ratio")
    );
    assert_eq!(backend.dma().capture_calls.get(), 1);
    assert_eq!(
        backend.codec_mut().set_mclk(11_289_600),
        Ok(())
    );
    assert_eq!(backend.capture(&mut capture, pcm16), Ok(4));
    assert_eq!(backend.dma().capture_calls.get(), 2);
    assert_eq!(bus.write_count(), 4);

    let (dma, codec) = backend.into_parts();
    assert_eq!(dma.capture_calls.get(), 2);
    assert_eq!(codec.mclk_hz(), 11_289_600);
}

#[test]
fn devaudio_backend_can_be_type_erased() {
    let bus = MockI2c::new();
    let codec = Es8388::new(&bus, 0x11).unwrap();
    let mut backend: Box<dyn AudioDmaBackend> =
        Box::new(Es8388AudioBackend::new(MockDma::new(), codec));
    let pcm = PcmFormat::new(48_000, 2, 16).unwrap();
    let progress = backend.service(DmaWindow::new(&[0u8; 4], &[]), pcm).unwrap();
    assert_eq!(progress.consumed_frames, 1);
    assert_eq!(bus.reg(REG_DACCONTROL1), 0x18);
}

#[test]
fn read_reg_and_bus_error_propagation() {
    let bus = MockI2c::new();
    bus.set_reg(REG_DACCONTROL4, 0x5A);
    let mut codec = Es8388::new(&bus, 0x10).unwrap();
    assert_eq!(codec.read_reg(REG_DACCONTROL4), Ok(0x5A));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x5A));
    assert_eq!(bus.reads.borrow().as_slice(), &[(0x10, REG_DACCONTROL4)]);

    assert_eq!(
        codec.cached_reg(ES8388_REG_COUNT as u8),
        Err("es8388: register out of range")
    );
    assert_eq!(
        codec.write_reg(ES8388_REG_COUNT as u8, 0),
        Err("es8388: register out of range")
    );
    assert_eq!(
        codec.read_reg(ES8388_REG_COUNT as u8),
        Err("es8388: register out of range")
    );
    assert_eq!(
        codec.update_bits(ES8388_REG_COUNT as u8, 1, 1),
        Err("es8388: register out of range")
    );

    bus.fail_writes.set(true);
    assert_eq!(
        codec.write_reg(REG_DACCONTROL4, 0x11),
        Err("mock i2c: write nak")
    );
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x5A));
    assert_eq!(codec.reset(), Err("mock i2c: write nak"));
    bus.fail_writes.set(false);

    bus.fail_reads.set(true);
    assert_eq!(codec.read_reg(REG_DACCONTROL4), Err("mock i2c: read nak"));
    assert_eq!(codec.cached_reg(REG_DACCONTROL4), Ok(0x5A));
    bus.fail_reads.set(false);
}

struct MockRkMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    codec: RefCell<BTreeMap<u8, u8>>,
    wire: RefCell<Vec<(u8, Vec<u8>)>>,
    tx_words: RefCell<Vec<u32>>,
    rx_bytes: RefCell<Vec<u8>>,
    rx_pos: Cell<usize>,
}

impl MockRkMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            codec: RefCell::new(BTreeMap::new()),
            wire: RefCell::new(Vec::new()),
            tx_words: RefCell::new(Vec::new()),
            rx_bytes: RefCell::new(Vec::new()),
            rx_pos: Cell::new(0),
        }
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn set_ipd(&self, bits: u32) {
        let cur = self.reg(rk::I2C_IPD);
        self.set_reg(rk::I2C_IPD, cur | bits);
    }

    fn start(&self) {
        let tx_count = self.reg(rk::I2C_TXCNT) as usize;
        let words = core::mem::take(&mut *self.tx_words.borrow_mut());
        let mut bytes = Vec::new();
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        bytes.truncate(tx_count);
        let con = self.reg(rk::I2C_CON);
        let mode = (con & rk::I2C_CON_MODE_MASK) >> rk::I2C_CON_MODE_SHIFT;
        let addr = ((self.reg(rk::I2C_MRXADDR) >> 1) & 0x7F) as u8;
        if mode == rk::I2C_MODE_MRX {
            let value = if let Some(&reg) = bytes.first() {
                self.codec.borrow().get(&reg).copied().unwrap_or(0)
            } else {
                0
            };
            self.rx_bytes.borrow_mut().clear();
            self.rx_bytes.borrow_mut().push(value);
            self.rx_pos.set(0);
            self.set_ipd(rk::I2C_INT_MBRF);
        } else {
            self.wire.borrow_mut().push((addr, bytes.clone()));
            if bytes.len() >= 2 {
                self.codec.borrow_mut().insert(bytes[0], bytes[1]);
            }
            self.set_ipd(rk::I2C_INT_MBTF);
        }
    }
}

impl rk::Mmio32 for MockRkMmio {
    fn read32(&self, off: usize) -> u32 {
        if off == rk::I2C_RXDATA {
            let pos = self.rx_pos.get();
            self.rx_pos.set(pos + 4);
            let rx = self.rx_bytes.borrow();
            let mut word = 0u32;
            for (i, byte) in rx.iter().skip(pos).take(4).enumerate() {
                word |= u32::from(*byte) << (i * 8);
            }
            return word;
        }
        self.reg(off)
    }

    fn write32(&self, off: usize, val: u32) {
        match off {
            rk::I2C_IPD => {
                let cur = self.reg(off);
                self.set_reg(off, cur & !val);
            }
            rk::I2C_TXDATA => {
                self.set_reg(off, val);
                self.tx_words.borrow_mut().push(val);
            }
            rk::I2C_CON => {
                self.set_reg(off, val);
                if val & rk::I2C_CON_START != 0 && val & rk::I2C_CON_EN != 0 {
                    self.start();
                } else if val & rk::I2C_CON_STOP != 0 {
                    self.set_ipd(rk::I2C_INT_STOP);
                }
            }
            _ => self.set_reg(off, val),
        }
    }
}

#[test]
fn rk3588_i2c_adapter_drives_es8388() {
    let io = MockRkMmio::new();
    let i2c = rk::RkI2c::new(&io);
    assert_eq!(i2c.init(200_000_000, 100_000), Ok(()));
    let mut codec = Es8388::new(&i2c, ES8388_OPI5PRO_I2C3_ADDR).unwrap();
    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    assert_eq!(io.codec.borrow().get(&REG_DACPOWER), Some(&0x3C));
    assert_eq!(io.codec.borrow().get(&REG_ADCPOWER), Some(&ADC_POWER_ON));
    assert_eq!(io.codec.borrow().get(&REG_DACCONTROL1), Some(&0x18));

    io.wire.borrow_mut().clear();
    codec.write_reg(REG_DACCONTROL4, 0x12).unwrap();
    assert_eq!(
        io.wire.borrow().last(),
        Some(&(0x11, vec![REG_DACCONTROL4, 0x12]))
    );
    assert_eq!(codec.read_reg(REG_DACCONTROL4), Ok(0x12));
    assert_eq!(io.codec.borrow().get(&REG_DACCONTROL4), Some(&0x12));

    codec.set_mute(true).unwrap();
    assert_ne!(
        io.codec.borrow().get(&REG_DACCONTROL3).copied().unwrap_or(0) & DACCONTROL3_MUTE,
        0
    );
}

struct MockK1Mmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    codec: RefCell<BTreeMap<u8, u8>>,
    wire: RefCell<Vec<(u8, Vec<u8>)>>,
    frame: RefCell<Vec<u8>>,
    cur_addr: Cell<u8>,
    read_mode: Cell<bool>,
    last_reg: Cell<u8>,
}

impl MockK1Mmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new(BTreeMap::new()),
            codec: RefCell::new(BTreeMap::new()),
            wire: RefCell::new(Vec::new()),
            frame: RefCell::new(Vec::new()),
            cur_addr: Cell::new(0),
            read_mode: Cell::new(false),
            last_reg: Cell::new(0),
        }
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn set_isr(&self, isr: u32) {
        self.set_reg(k1::REG_ISR, isr);
    }

    fn on_icr_write(&self, val: u32) {
        if val & k1::ICR_UR != 0 {
            self.set_isr(0);
            return;
        }
        if val & k1::ICR_RSTREQ != 0 {
            let isr = self.reg(k1::REG_ISR) & !(k1::ISR_UB | k1::ISR_IBB);
            self.set_isr(isr);
            return;
        }
        if val & k1::ICR_TB == 0 {
            return;
        }
        let mut isr = self.reg(k1::REG_ISR) & !(k1::ISR_ITE | k1::ISR_IRF | k1::ISR_ACKNAK);
        if val & k1::ICR_START != 0 {
            if !self.read_mode.get() && self.frame.borrow().len() == 1 {
                let reg = self.frame.borrow()[0];
                self.last_reg.set(reg);
            }
            self.frame.borrow_mut().clear();
            let idbr = self.reg(k1::REG_IDBR) & 0xFF;
            self.cur_addr.set((idbr >> 1) as u8);
            self.read_mode.set(idbr & 1 != 0);
            isr |= k1::ISR_ITE | k1::ISR_IBB;
            self.set_isr(isr);
        } else if val & k1::ICR_STOP != 0 {
            if !self.read_mode.get() {
                let frame = core::mem::take(&mut *self.frame.borrow_mut());
                if !frame.is_empty() {
                    self.wire.borrow_mut().push((self.cur_addr.get(), frame.clone()));
                    if frame.len() >= 2 {
                        self.codec.borrow_mut().insert(frame[0], frame[1]);
                    }
                }
            } else {
                self.frame.borrow_mut().clear();
                self.read_mode.set(false);
            }
            isr |= k1::ISR_MSD | k1::ISR_ITE;
            isr &= !k1::ISR_IBB;
            self.set_isr(isr);
        } else if self.read_mode.get() {
            let value = self
                .codec
                .borrow()
                .get(&self.last_reg.get())
                .copied()
                .unwrap_or(0);
            self.set_reg(k1::REG_IDBR, u32::from(value));
            isr |= k1::ISR_IRF;
            self.set_isr(isr);
        } else {
            let b = (self.reg(k1::REG_IDBR) & 0xFF) as u8;
            self.frame.borrow_mut().push(b);
            isr |= k1::ISR_ITE;
            self.set_isr(isr);
        }
    }
}

impl k1::Mmio32 for MockK1Mmio {
    fn read32(&self, off: usize) -> u32 {
        self.reg(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.set_reg(off, val);
        if off == k1::REG_ICR {
            self.on_icr_write(val);
        }
    }
}

#[test]
fn k1_i2c_adapter_drives_es8388() {
    let io = MockK1Mmio::new();
    let i2c = k1::K1I2c::new(&io);
    let mut codec = Es8388::new(&i2c, ES8388_OPI_RV2_I2C_ADDR).unwrap();
    assert_eq!(codec.init(&CodecConfig::default()), Ok(()));
    assert_eq!(io.codec.borrow().get(&REG_DACPOWER), Some(&0x3C));
    assert_eq!(io.codec.borrow().get(&REG_ADCPOWER), Some(&ADC_POWER_ON));
    assert_eq!(io.codec.borrow().get(&REG_DACCONTROL4), Some(&0x00));

    io.wire.borrow_mut().clear();
    codec.write_reg(REG_DACCONTROL5, 0x33).unwrap();
    assert_eq!(
        io.wire.borrow().last(),
        Some(&(0x10, vec![REG_DACCONTROL5, 0x33]))
    );
    assert_eq!(codec.read_reg(REG_DACCONTROL5), Ok(0x33));

    codec.set_mute(true).unwrap();
    assert_ne!(
        io.codec.borrow().get(&REG_DACCONTROL3).copied().unwrap_or(0) & DACCONTROL3_MUTE,
        0
    );
}

#[test]
fn k1_i2c_adapter_rejects_non_register_reads() {
    let io = MockK1Mmio::new();
    let i2c = k1::K1I2c::new(&io);
    let mut rx = [0u8; 1];
    assert_eq!(
        I2cBus::write_read(&i2c, 0x10, &[0x00, 0x01], &mut rx),
        Err("es8388: k1 i2c read expects one register byte")
    );
    assert_eq!(
        I2cBus::write_read(&i2c, 0x10, &[0x00], &mut []),
        Err("es8388: empty i2c read")
    );
}
