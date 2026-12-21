//! Host tests for RK3588S TSADC, Rockchip PWM v2/v3 and the hysteretic fan.

use core::cell::RefCell;
use std::collections::BTreeMap;

use crate::rk3588_thermal_fan::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<Op>>,
}

impl MockMmio {
    fn new() -> Self {
        Self { regs: RefCell::new(BTreeMap::new()), log: RefCell::new(Vec::new()) }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn ops(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn writes(&self) -> Vec<(usize, u32)> {
        self.log
            .borrow()
            .iter()
            .filter_map(|op| match op {
                Op::Write(off, val) => Some((*off, *val)),
                Op::Read(_) => None,
            })
            .collect()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        self.reg(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        self.regs.borrow_mut().insert(off, val);
    }
}

// ---------------------------------------------------------------------------
// TSADC
// ---------------------------------------------------------------------------

#[test]
fn tsadc_register_map_and_channel_layout() {
    assert_eq!(RK3588_TSADC_BASE, 0xFEC0_0000);
    assert_eq!(RK3588_PWM2_BASE, 0xFD8B_0020);
    assert_eq!(RK3588_PWM_FAN_PERIOD_NS, 50_000);
    assert_eq!(TSADC_CHANNELS, 7);
    assert_eq!(TSADC_DATA_MASK, 0x1FF);

    assert_eq!(TSADC_USER_CON, 0x00);
    assert_eq!(TSADC_AUTO_CON, 0x04);
    assert_eq!(TSADC_INT_EN, 0x08);
    assert_eq!(TSADC_AUTO_SRC_CON, 0x0C);
    assert_eq!(TSADC_HT_INT_EN, 0x14);
    assert_eq!(TSADC_HSHUT_GPIO_INT_EN, 0x18);
    assert_eq!(TSADC_HSHUT_CRU_INT_EN, 0x1C);
    assert_eq!(TSADC_INT_PD, 0x24);
    assert_eq!(TSADC_HSHUT_PD, 0x28);
    assert_eq!(TSADC_DATA_BASE, 0x2C);
    assert_eq!(TSADC_COMP_INT_BASE, 0x6C);
    assert_eq!(TSADC_COMP_SHUT_BASE, 0x10C);
    assert_eq!(TSADC_HIGHT_INT_DEBOUNCE, 0x14C);
    assert_eq!(TSADC_HIGHT_TSHUT_DEBOUNCE, 0x150);
    assert_eq!(TSADC_AUTO_PERIOD, 0x154);
    assert_eq!(TSADC_AUTO_PERIOD_HT, 0x158);

    for (i, ch) in ThermalChannel::ALL.iter().enumerate() {
        assert_eq!(ch.index(), i);
        assert_eq!(ThermalChannel::from_index(i), Ok(*ch));
        assert_eq!(tsadc_data_offset(*ch), 0x2C + i * 4);
        assert_eq!(tsadc_comp_int_offset(*ch), 0x6C + i * 4);
        assert_eq!(tsadc_comp_shut_offset(*ch), 0x10C + i * 4);
        assert_eq!(tsadc_src_en(*ch), 1u32 << i);
        assert_eq!(tsadc_src_mask(*ch), 1u32 << (16 + i));
    }
    assert_eq!(tsadc_data_offset(ThermalChannel::Npu), 0x44);
    assert_eq!(tsadc_comp_int_offset(ThermalChannel::Npu), 0x84);
    assert_eq!(tsadc_comp_shut_offset(ThermalChannel::Npu), 0x124);
    assert_eq!(ThermalChannel::from_index(7), Err("rk3588 tsadc: invalid channel"));
}

#[test]
fn tsadc_code_to_temp_exact_points_and_mask() {
    assert_eq!(tsadc_code_to_temp_mc(215), Ok(-40_000));
    assert_eq!(tsadc_code_to_temp_mc(285), Ok(25_000));
    assert_eq!(tsadc_code_to_temp_mc(350), Ok(85_000));
    assert_eq!(tsadc_code_to_temp_mc(395), Ok(125_000));
    assert_eq!(tsadc_code_to_temp_mc(0x200 | 285), Ok(25_000));
    assert_eq!(tsadc_code_to_temp_mc(0xF000_0000 | 350), Ok(85_000));
}

#[test]
fn tsadc_code_to_temp_interpolates_and_clamps() {
    assert_eq!(tsadc_code_to_temp_mc(216), Ok(-39_072));
    assert_eq!(tsadc_code_to_temp_mc(250), Ok(-7_500));
    assert_eq!(tsadc_code_to_temp_mc(300), Ok(38_846));
    assert_eq!(tsadc_code_to_temp_mc(394), Ok(124_111));
    assert_eq!(tsadc_code_to_temp_mc(395), Ok(125_000));
    assert_eq!(tsadc_code_to_temp_mc(511), Ok(125_000));
    assert_eq!(tsadc_code_to_temp_mc(0xFFFF), Ok(125_000));
}

#[test]
fn tsadc_code_to_temp_rejects_low_codes() {
    for code in [0, 1, 214, 0x200] {
        assert_eq!(tsadc_code_to_temp_mc(code), Err("rk3588 tsadc: invalid adc code"));
    }
}

#[test]
fn tsadc_temp_to_code_exact_and_interpolated() {
    assert_eq!(tsadc_temp_to_code(-40_000), Ok(0));
    assert_eq!(tsadc_temp_to_code(25_000), Ok(285));
    assert_eq!(tsadc_temp_to_code(85_000), Ok(350));
    assert_eq!(tsadc_temp_to_code(125_000), Ok(395));

    assert_eq!(tsadc_temp_to_code(-39_999), Ok(215));
    assert_eq!(tsadc_temp_to_code(-10_000), Ok(247));
    assert_eq!(tsadc_temp_to_code(0), Ok(258));
    assert_eq!(tsadc_temp_to_code(30_000), Ok(290));
    assert_eq!(tsadc_temp_to_code(90_000), Ok(355));
    assert_eq!(tsadc_temp_to_code(124_999), Ok(394));
}

#[test]
fn tsadc_temp_to_code_rejects_out_of_range() {
    for temp in [-40_001, 125_001, i32::MAX, i32::MIN] {
        assert_eq!(tsadc_temp_to_code(temp), Err("rk3588 tsadc: temperature out of range"));
    }
}

#[test]
fn tsadc_init_low_polarity_writes_timings_and_enables() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    tsadc.init(ShutdownPolarity::Low);

    assert_eq!(
        mmio.writes(),
        vec![
            (TSADC_AUTO_PERIOD, 5000),
            (TSADC_AUTO_PERIOD_HT, 5000),
            (TSADC_HIGHT_INT_DEBOUNCE, 4),
            (TSADC_HIGHT_TSHUT_DEBOUNCE, 4),
            (TSADC_AUTO_CON, 0x0100_0000),
            (TSADC_AUTO_CON, 0x0001_0001),
        ]
    );
    assert_eq!(mmio.reg(TSADC_AUTO_CON), 0x0001_0001);
}

#[test]
fn tsadc_init_high_polarity_sets_polarity_value_bits() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    tsadc.init(ShutdownPolarity::High);

    assert_eq!(
        mmio.writes(),
        vec![
            (TSADC_AUTO_PERIOD, 5000),
            (TSADC_AUTO_PERIOD_HT, 5000),
            (TSADC_HIGHT_INT_DEBOUNCE, 4),
            (TSADC_HIGHT_TSHUT_DEBOUNCE, 4),
            (TSADC_AUTO_CON, 0x0100_0100),
            (TSADC_AUTO_CON, 0x0001_0001),
        ]
    );

    mmio.clear_log();
    tsadc.set_shutdown_polarity(ShutdownPolarity::Low);
    assert_eq!(mmio.writes(), vec![(TSADC_AUTO_CON, 0x0100_0000)]);
}

#[test]
fn tsadc_enable_disable_write_mask_values() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    tsadc.enable();
    tsadc.disable();
    tsadc.enable();

    assert_eq!(
        mmio.writes(),
        vec![
            (TSADC_AUTO_CON, 0x0001_0001),
            (TSADC_AUTO_CON, 0x0001_0000),
            (TSADC_AUTO_CON, 0x0001_0001),
        ]
    );
}

#[test]
fn tsadc_reads_and_converts_all_channels() {
    let mmio = MockMmio::new();
    let raw = [215, 285, 320, 350, 370, 395, 400];
    for (i, ch) in ThermalChannel::ALL.iter().enumerate() {
        mmio.set(tsadc_data_offset(*ch), raw[i]);
    }
    let tsadc = RkTsadc::new(&mmio);

    let temps = tsadc.read_all_temp_mc();
    let expected = [-40_000, 25_000, 57_307, 85_000, 102_777, 125_000, 125_000];
    for i in 0..TSADC_CHANNELS {
        assert_eq!(temps[i], Ok(expected[i]));
    }
    assert_eq!(tsadc.read_code(ThermalChannel::Gpu), 395);

    mmio.set(tsadc_data_offset(ThermalChannel::Top), 0x200 | 285);
    assert_eq!(tsadc.read_code(ThermalChannel::Top), 285);
    assert_eq!(tsadc.read_temp_mc(ThermalChannel::Top), Ok(25_000));
}

#[test]
fn tsadc_read_invalid_code_is_error() {
    let mmio = MockMmio::new();
    for ch in ThermalChannel::ALL {
        mmio.set(tsadc_data_offset(ch), 285);
    }
    mmio.set(tsadc_data_offset(ThermalChannel::Npu), 214);
    let tsadc = RkTsadc::new(&mmio);

    assert_eq!(tsadc.read_temp_mc(ThermalChannel::Npu), Err("rk3588 tsadc: invalid adc code"));
    let temps = tsadc.read_all_temp_mc();
    for temp in &temps[..6] {
        assert_eq!(*temp, Ok(25_000));
    }
    assert_eq!(temps[6], Err("rk3588 tsadc: invalid adc code"));
}

#[test]
fn tsadc_alarm_programming_and_bounds() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    assert_eq!(tsadc.set_alarm_temp(ThermalChannel::Center, 85_000), Ok(()));
    assert_eq!(mmio.reg(tsadc_comp_int_offset(ThermalChannel::Center)), 350);
    assert_eq!(mmio.reg(TSADC_HT_INT_EN), (1 << 4) | (1 << 20));
    assert_eq!(
        mmio.writes(),
        vec![
            (tsadc_comp_int_offset(ThermalChannel::Center), 350),
            (TSADC_HT_INT_EN, (1 << 4) | (1 << 20)),
        ]
    );

    mmio.clear_log();
    tsadc.disable_alarm(ThermalChannel::Center);
    assert_eq!(mmio.reg(TSADC_HT_INT_EN), 1 << 20);
    assert_eq!(mmio.writes(), vec![(TSADC_HT_INT_EN, 1 << 20)]);

    mmio.clear_log();
    assert_eq!(
        tsadc.set_alarm_temp(ThermalChannel::Gpu, 125_001),
        Err("rk3588 tsadc: temperature out of range")
    );
    assert_eq!(
        tsadc.set_alarm_temp(ThermalChannel::Gpu, -40_001),
        Err("rk3588 tsadc: temperature out of range")
    );
    assert!(mmio.writes().is_empty());

    assert_eq!(tsadc.set_alarm_temp(ThermalChannel::Top, -40_000), Ok(()));
    assert_eq!(mmio.reg(tsadc_comp_int_offset(ThermalChannel::Top)), 0);
    assert_eq!(mmio.reg(TSADC_HT_INT_EN), (1 << 0) | (1 << 16));

    mmio.clear_log();
    assert_eq!(tsadc.set_alarm_temp(ThermalChannel::Npu, 125_000), Ok(()));
    assert_eq!(mmio.reg(tsadc_comp_int_offset(ThermalChannel::Npu)), 395);
    assert_eq!(mmio.reg(TSADC_HT_INT_EN), (1 << 6) | (1 << 22));
}

#[test]
fn tsadc_shutdown_mode_programming() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    tsadc.set_shutdown_mode(ThermalChannel::BigCore0, ShutdownMode::Cru);
    assert_eq!(mmio.reg(TSADC_HSHUT_GPIO_INT_EN), 1 << 17);
    assert_eq!(mmio.reg(TSADC_HSHUT_CRU_INT_EN), (1 << 1) | (1 << 17));

    mmio.clear_log();
    tsadc.set_shutdown_mode(ThermalChannel::BigCore1, ShutdownMode::Gpio);
    assert_eq!(mmio.reg(TSADC_HSHUT_GPIO_INT_EN), (1 << 2) | (1 << 18));
    assert_eq!(mmio.reg(TSADC_HSHUT_CRU_INT_EN), 1 << 18);
    assert_eq!(
        mmio.writes(),
        vec![(TSADC_HSHUT_GPIO_INT_EN, (1 << 2) | (1 << 18)), (TSADC_HSHUT_CRU_INT_EN, 1 << 18),]
    );
}

#[test]
fn tsadc_shutdown_trip_programming_and_order() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    assert_eq!(tsadc.set_shutdown_temp(ThermalChannel::Gpu, 95_000), Ok(()));
    assert_eq!(mmio.reg(tsadc_comp_shut_offset(ThermalChannel::Gpu)), 361);
    assert_eq!(mmio.reg(TSADC_AUTO_SRC_CON), (1 << 5) | (1 << 21));
    assert_eq!(
        mmio.writes(),
        vec![
            (tsadc_comp_shut_offset(ThermalChannel::Gpu), 361),
            (TSADC_AUTO_SRC_CON, (1 << 5) | (1 << 21)),
        ]
    );

    mmio.clear_log();
    assert_eq!(
        tsadc.configure_shutdown(ThermalChannel::LittleCore, 95_000, ShutdownMode::Gpio),
        Ok(())
    );
    assert_eq!(
        mmio.writes(),
        vec![
            (TSADC_HSHUT_GPIO_INT_EN, (1 << 3) | (1 << 19)),
            (TSADC_HSHUT_CRU_INT_EN, 1 << 19),
            (tsadc_comp_shut_offset(ThermalChannel::LittleCore), 361),
            (TSADC_AUTO_SRC_CON, (1 << 3) | (1 << 19)),
        ]
    );

    for ch in ThermalChannel::ALL {
        mmio.clear_log();
        assert_eq!(tsadc.configure_shutdown(ch, 125_000, ShutdownMode::Cru), Ok(()));
        assert_eq!(mmio.reg(tsadc_comp_shut_offset(ch)), 395);
    }
}

#[test]
fn tsadc_shutdown_invalid_temperature_writes_nothing() {
    let mmio = MockMmio::new();
    let tsadc = RkTsadc::new(&mmio);

    assert_eq!(
        tsadc.configure_shutdown(ThermalChannel::Gpu, 125_001, ShutdownMode::Gpio),
        Err("rk3588 tsadc: temperature out of range")
    );
    assert_eq!(
        tsadc.set_shutdown_temp(ThermalChannel::Npu, -40_001),
        Err("rk3588 tsadc: temperature out of range")
    );
    assert!(mmio.ops().is_empty());

    assert_eq!(
        tsadc.configure_shutdown(ThermalChannel::Center, -40_000, ShutdownMode::Cru),
        Ok(())
    );
    assert_eq!(mmio.reg(tsadc_comp_shut_offset(ThermalChannel::Center)), 0);
}

#[test]
fn tsadc_irq_ack_clears_status_registers() {
    let mmio = MockMmio::new();
    mmio.set(TSADC_INT_PD, 0x0000_00A5);
    mmio.set(TSADC_HSHUT_PD, 0x0003_0003);
    mmio.clear_log();
    let tsadc = RkTsadc::new(&mmio);

    tsadc.ack_irq();

    assert_eq!(
        mmio.ops(),
        vec![
            Op::Read(TSADC_INT_PD),
            Op::Write(TSADC_INT_PD, 0x0000_00A5),
            Op::Read(TSADC_HSHUT_PD),
            Op::Write(TSADC_HSHUT_PD, 0x0002_0003),
        ]
    );
}

// ---------------------------------------------------------------------------
// PWM v2/v3
// ---------------------------------------------------------------------------

#[test]
fn pwm_tick_math_period_and_duty() {
    assert_eq!(pwm_ns_to_ticks(100_000_000, 50_000), Ok(5000));
    assert_eq!(pwm_ns_to_ticks(100_000_000, 0), Ok(0));
    assert_eq!(pwm_ns_to_ticks(100_000_000, 10), Ok(1));
    assert_eq!(pwm_ns_to_ticks(100_000_000, 9), Ok(0));
    assert_eq!(pwm_ns_to_ticks(24_000_000, 1_000_000), Ok(24_000));
    assert_eq!(pwm_ns_to_ticks(24_000_000, 50_001), Ok(1200));
    assert_eq!(pwm_ns_to_ticks(100_000_000, u64::MAX), Ok(u32::MAX));
    assert_eq!(pwm_ns_to_ticks(0, 50_000), Err("rk3588 pwm: zero clock"));
}

#[test]
fn pwm_period_duty_ticks_validation_and_bounds() {
    assert_eq!(pwm_period_duty_ticks(100_000_000, 50_000, 25_000), Ok((5000, 2500)));
    assert_eq!(pwm_period_duty_ticks(100_000_000, 50_000, 0), Ok((5000, 0)));
    assert_eq!(pwm_period_duty_ticks(100_000_000, 50_000, 50_000), Ok((5000, 5000)));
    assert_eq!(pwm_period_duty_ticks(24_000_000, 50_001, 25_001), Ok((1200, 600)));
    assert_eq!(pwm_period_duty_ticks(0, 50_000, 0), Err("rk3588 pwm: zero clock"));
    assert_eq!(pwm_period_duty_ticks(100_000_000, 0, 0), Err("rk3588 pwm: zero period"));
    assert_eq!(
        pwm_period_duty_ticks(100_000_000, 50_000, 50_001),
        Err("rk3588 pwm: duty exceeds period")
    );
    assert_eq!(pwm_period_duty_ticks(100_000_000, 1, 0), Err("rk3588 pwm: period below one tick"));
    assert_eq!(pwm_period_duty_ticks(1_000_000_000, u64::MAX, u64::MAX), Ok((u32::MAX, u32::MAX)));
}

#[test]
fn pwm_v2_configure_writes_period_duty_and_polarity() {
    let mmio = MockMmio::new();
    let pwm = RkPwm::new(&mmio);
    assert_eq!(pwm.version(), PwmVersion::V2);

    assert_eq!(pwm.configure(100_000_000, 50_000, 12_500, PwmPolarity::Normal), Ok(()));
    assert_eq!(mmio.reg(PWM_PERIOD), 5000);
    assert_eq!(mmio.reg(PWM_DUTY), 1250);
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_DUTY_POSITIVE);
    assert_eq!(
        mmio.ops(),
        vec![
            Op::Read(PWM_CTRL),
            Op::Write(PWM_PERIOD, 5000),
            Op::Write(PWM_DUTY, 1250),
            Op::Write(PWM_CTRL, PWM_CTRL_DUTY_POSITIVE),
        ]
    );

    mmio.clear_log();
    assert_eq!(pwm.configure(100_000_000, 50_000, 50_000, PwmPolarity::Inverted), Ok(()));
    assert_eq!(mmio.reg(PWM_DUTY), 5000);
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_INACTIVE_POSITIVE);
    assert_eq!(pwm.period_ticks(), 5000);
    assert_eq!(pwm.duty_ticks(), 5000);
    assert_eq!(pwm.ctrl(), PWM_CTRL_INACTIVE_POSITIVE);
}

#[test]
fn pwm_v3_configure_locks_and_unlocks_updates() {
    let mmio = MockMmio::new();
    let pwm = RkPwm::with_version(&mmio, PwmVersion::V3);
    assert_eq!(pwm.version(), PwmVersion::V3);

    assert_eq!(pwm.configure(100_000_000, 50_000, 25_000, PwmPolarity::Normal), Ok(()));
    assert_eq!(
        mmio.ops(),
        vec![
            Op::Read(PWM_CTRL),
            Op::Write(PWM_CTRL, PWM_CTRL_LOCK_EN),
            Op::Write(PWM_PERIOD, 5000),
            Op::Write(PWM_DUTY, 2500),
            Op::Write(PWM_CTRL, PWM_CTRL_DUTY_POSITIVE),
        ]
    );

    let enabled_inverted = PWM_CTRL_ENABLE_CONF | PWM_CTRL_INACTIVE_POSITIVE;
    mmio.set(PWM_CTRL, enabled_inverted);
    mmio.clear_log();
    assert_eq!(pwm.configure(100_000_000, 50_000, 12_500, PwmPolarity::Normal), Ok(()));
    assert_eq!(mmio.ops()[1], Op::Write(PWM_CTRL, enabled_inverted | PWM_CTRL_LOCK_EN));
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_ENABLE_CONF | PWM_CTRL_DUTY_POSITIVE);
}

#[test]
fn pwm_enable_disable_preserve_polarity_and_configure_preserves_enable() {
    let mmio = MockMmio::new();
    let pwm = RkPwm::new(&mmio);

    assert_eq!(pwm.configure(100_000_000, 50_000, 25_000, PwmPolarity::Normal), Ok(()));
    pwm.enable();
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_ENABLE_CONF | PWM_CTRL_DUTY_POSITIVE);
    assert!(pwm.is_enabled());

    assert_eq!(pwm.configure(100_000_000, 50_000, 25_000, PwmPolarity::Inverted), Ok(()));
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_ENABLE_CONF | PWM_CTRL_INACTIVE_POSITIVE);
    assert!(pwm.is_enabled());

    pwm.disable();
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_INACTIVE_POSITIVE);
    assert!(!pwm.is_enabled());
}

#[test]
fn pwm_configure_errors_leave_registers_untouched() {
    let mmio = MockMmio::new();
    let pwm = RkPwm::new(&mmio);
    mmio.clear_log();

    assert_eq!(
        pwm.configure(100_000_000, 50_000, 50_001, PwmPolarity::Normal),
        Err("rk3588 pwm: duty exceeds period")
    );
    assert_eq!(pwm.configure(0, 50_000, 0, PwmPolarity::Normal), Err("rk3588 pwm: zero clock"));
    assert_eq!(
        pwm.configure(100_000_000, 0, 0, PwmPolarity::Normal),
        Err("rk3588 pwm: zero period")
    );
    assert_eq!(
        pwm.configure(100_000_000, 1, 0, PwmPolarity::Normal),
        Err("rk3588 pwm: period below one tick")
    );
    assert!(mmio.ops().is_empty());
}

// ---------------------------------------------------------------------------
// Hysteresis fan curve
// ---------------------------------------------------------------------------

fn fan_curve() -> FanCurve {
    FanCurve::new(
        &[
            FanCurvePoint::new(-10_000, 0),
            FanCurvePoint::new(50_000, 300),
            FanCurvePoint::new(60_000, 600),
            FanCurvePoint::new(70_000, 1000),
        ],
        5_000,
    )
    .unwrap()
}

fn pwm_config() -> PwmFanConfig {
    PwmFanConfig::new(100_000_000, RK3588_PWM_FAN_PERIOD_NS)
}

#[test]
fn fan_curve_validation() {
    assert_eq!(FanCurve::new(&[], 1000), Err("rk3588 fan: empty curve"));
    assert_eq!(
        FanCurve::new(&[FanCurvePoint::new(0, 0); 9], 1000),
        Err("rk3588 fan: curve too long")
    );
    assert_eq!(
        FanCurve::new(&[FanCurvePoint::new(0, 1001)], 1000),
        Err("rk3588 fan: duty out of range")
    );
    assert_eq!(
        FanCurve::new(&[FanCurvePoint::new(0, 0), FanCurvePoint::new(0, 100)], 1000),
        Err("rk3588 fan: curve not ascending")
    );
    assert_eq!(
        FanCurve::new(&[FanCurvePoint::new(100, 0), FanCurvePoint::new(50, 100)], 1000),
        Err("rk3588 fan: curve not ascending")
    );
    assert_eq!(
        FanCurve::new(&[FanCurvePoint::new(0, 500), FanCurvePoint::new(50, 100)], 1000),
        Err("rk3588 fan: duty must be non-decreasing")
    );

    let curve =
        FanCurve::new(&[FanCurvePoint::new(0, 0), FanCurvePoint::new(50_000, 1000)], 5000).unwrap();
    assert_eq!(curve.points().len(), 2);
    assert_eq!(curve.points()[1], FanCurvePoint::new(50_000, 1000));
    assert_eq!(curve.hysteresis_mc(), 5000);

    let mut max_points = [FanCurvePoint::new(0, 0); FAN_MAX_CURVE_POINTS];
    for (i, point) in max_points.iter_mut().enumerate() {
        *point = FanCurvePoint::new(i as i32 * 1000, 0);
    }
    let curve = FanCurve::new(&max_points, 0).unwrap();
    assert_eq!(curve.points().len(), FAN_MAX_CURVE_POINTS);
}

#[test]
fn hysteresis_steps_up_immediately_and_down_with_band() {
    let mut fan = HysteresisFan::new(fan_curve());
    assert_eq!(fan.index(), 0);
    assert_eq!(fan.duty_permille(), 0);

    assert_eq!(fan.update(25_000), 0);
    assert_eq!(fan.update(49_999), 0);
    assert_eq!(fan.update(50_000), 300);
    assert_eq!(fan.index(), 1);
    assert_eq!(fan.update(54_999), 300);
    assert_eq!(fan.update(45_000), 0);
    assert_eq!(fan.index(), 0);

    assert_eq!(fan.update(50_000), 300);
    assert_eq!(fan.update(65_000), 600);
    assert_eq!(fan.index(), 2);
    assert_eq!(fan.update(55_001), 600);
    assert_eq!(fan.update(55_000), 300);
    assert_eq!(fan.index(), 1);

    assert_eq!(fan.update(65_000), 600);
    assert_eq!(fan.update(75_000), 1000);
    assert_eq!(fan.index(), 3);
    assert_eq!(fan.update(65_001), 1000);
    assert_eq!(fan.update(65_000), 600);
    assert_eq!(fan.index(), 2);
    assert_eq!(fan.update(-11_000), 0);
    assert_eq!(fan.index(), 0);
}

#[test]
fn hysteresis_jumps_and_clamps_extremes() {
    let mut fan = HysteresisFan::new(fan_curve());

    assert_eq!(fan.update(69_999), 600);
    assert_eq!(fan.index(), 2);
    assert_eq!(fan.update(100_000), 1000);
    assert_eq!(fan.index(), 3);
    assert_eq!(fan.update(i32::MIN), 0);
    assert_eq!(fan.index(), 0);
    assert_eq!(fan.update(i32::MAX), 1000);
    assert_eq!(fan.index(), 3);
}

#[test]
fn hysteresis_zero_drops_below_threshold() {
    let curve =
        FanCurve::new(&[FanCurvePoint::new(40_000, 0), FanCurvePoint::new(60_000, 1000)], 0)
            .unwrap();
    let mut fan = HysteresisFan::new(curve);
    assert_eq!(fan.update(59_999), 0);
    assert_eq!(fan.update(60_000), 1000);
    assert_eq!(fan.update(59_999), 0);
    assert_eq!(fan.index(), 0);
    assert_eq!(fan.update(60_000), 1000);
    assert_eq!(fan.update(60_000), 1000);
}

#[test]
fn hysteresis_saturates_with_large_band() {
    let curve =
        FanCurve::new(&[FanCurvePoint::new(-40_000, 0), FanCurvePoint::new(0, 1000)], u32::MAX)
            .unwrap();
    let mut fan = HysteresisFan::new(curve);
    assert_eq!(fan.update(10_000), 1000);
    assert_eq!(fan.index(), 1);
    assert_eq!(fan.update(i32::MIN), 1000);
    assert_eq!(fan.index(), 1);
}

#[test]
fn hysteresis_single_point_and_reset() {
    let curve = FanCurve::new(&[FanCurvePoint::new(25_000, 500)], 1000).unwrap();
    let mut fan = HysteresisFan::new(curve);
    assert_eq!(fan.duty_permille(), 500);
    assert_eq!(fan.update(-100_000), 500);
    assert_eq!(fan.update(100_000), 500);
    assert_eq!(fan.index(), 0);

    let curve = fan_curve();
    let mut fan = HysteresisFan::new(curve);
    assert_eq!(fan.update(80_000), 1000);
    assert_eq!(fan.index(), 3);
    assert_eq!(fan.reset(), 0);
    assert_eq!(fan.index(), 0);
    assert_eq!(fan.duty_permille(), 0);
    assert_eq!(fan.curve(), &curve);
}

#[test]
fn hysteresis_plateau_holds_duty_across_steps() {
    let curve = FanCurve::new(
        &[
            FanCurvePoint::new(0, 0),
            FanCurvePoint::new(40_000, 500),
            FanCurvePoint::new(50_000, 500),
            FanCurvePoint::new(60_000, 1000),
        ],
        2_000,
    )
    .unwrap();
    let mut fan = HysteresisFan::new(curve);
    assert_eq!(fan.update(40_000), 500);
    assert_eq!(fan.index(), 1);
    assert_eq!(fan.update(50_000), 500);
    assert_eq!(fan.index(), 2);
    assert_eq!(fan.update(48_000), 500);
    assert_eq!(fan.index(), 1);
    assert_eq!(fan.update(37_999), 0);
    assert_eq!(fan.index(), 0);
    assert_eq!(fan.update(60_000), 1000);
    assert_eq!(fan.index(), 3);
}

// ---------------------------------------------------------------------------
// PWM fan integration
// ---------------------------------------------------------------------------

#[test]
fn pwm_fan_config_builder_defaults() {
    let cfg = PwmFanConfig::new(24_000_000, 50_000);
    assert_eq!(cfg.clk_hz, 24_000_000);
    assert_eq!(cfg.period_ns, 50_000);
    assert_eq!(cfg.polarity, PwmPolarity::Normal);
    assert_eq!(cfg.version, PwmVersion::V2);

    let cfg = cfg.with_polarity(PwmPolarity::Inverted).with_version(PwmVersion::V3);
    assert_eq!(cfg.polarity, PwmPolarity::Inverted);
    assert_eq!(cfg.version, PwmVersion::V3);
}

#[test]
fn pwm_fan_new_validates_config_and_writes_nothing() {
    let mmio = MockMmio::new();
    let fan = HysteresisFan::new(fan_curve());

    assert_eq!(
        PwmFan::new(&mmio, fan, PwmFanConfig::new(0, 50_000)).err(),
        Some("rk3588 pwm: zero clock")
    );
    assert_eq!(
        PwmFan::new(&mmio, fan, PwmFanConfig::new(100_000_000, 0)).err(),
        Some("rk3588 pwm: zero period")
    );
    assert_eq!(
        PwmFan::new(&mmio, fan, PwmFanConfig::new(100_000_000, 1)).err(),
        Some("rk3588 pwm: period below one tick")
    );
    assert!(mmio.ops().is_empty());

    let fanctl = PwmFan::new(&mmio, fan, pwm_config()).unwrap();
    assert_eq!(fanctl.config(), pwm_config());
    assert_eq!(fanctl.pwm().version(), PwmVersion::V2);
    assert_eq!(fanctl.fan().index(), 0);
    assert_eq!(fanctl.fan().duty_permille(), 0);
    assert!(mmio.ops().is_empty());
}

#[test]
fn pwm_fan_update_programs_pwm_and_tracks_hysteresis() {
    let mmio = MockMmio::new();
    let fan = HysteresisFan::new(fan_curve());
    let mut fan = PwmFan::new(&mmio, fan, pwm_config()).unwrap();

    fan.enable();
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_ENABLE_CONF);

    assert_eq!(fan.update(25_000), Ok(0));
    assert_eq!(mmio.reg(PWM_PERIOD), 5000);
    assert_eq!(mmio.reg(PWM_DUTY), 0);
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_ENABLE_CONF | PWM_CTRL_DUTY_POSITIVE);

    assert_eq!(fan.update(50_000), Ok(300));
    assert_eq!(mmio.reg(PWM_DUTY), 1500);
    assert_eq!(fan.fan().index(), 1);

    assert_eq!(fan.update(80_000), Ok(1000));
    assert_eq!(mmio.reg(PWM_PERIOD), 5000);
    assert_eq!(mmio.reg(PWM_DUTY), 5000);
    assert!(fan.pwm().is_enabled());

    assert_eq!(fan.update(76_000), Ok(1000));
    assert_eq!(fan.fan().index(), 3);
    assert_eq!(fan.update(65_000), Ok(600));
    assert_eq!(mmio.reg(PWM_DUTY), 3000);
    assert_eq!(fan.fan().index(), 2);

    fan.disable();
    assert!(!fan.pwm().is_enabled());
}

#[test]
fn pwm_fan_v3_inverted_apply_duty() {
    let mmio = MockMmio::new();
    let cfg = PwmFanConfig::new(100_000_000, 50_000)
        .with_polarity(PwmPolarity::Inverted)
        .with_version(PwmVersion::V3);
    let fan = HysteresisFan::new(fan_curve());
    let fan = PwmFan::new(&mmio, fan, cfg).unwrap();

    assert_eq!(fan.apply_duty(333), Ok(()));
    assert_eq!(mmio.reg(PWM_PERIOD), 5000);
    assert_eq!(mmio.reg(PWM_DUTY), 1665);
    assert_eq!(mmio.reg(PWM_CTRL), PWM_CTRL_INACTIVE_POSITIVE);

    mmio.clear_log();
    assert_eq!(fan.apply_duty(1001), Err("rk3588 fan: duty out of range"));
    assert!(mmio.ops().is_empty());

    assert_eq!(fan.apply_duty(0), Ok(()));
    assert_eq!(mmio.reg(PWM_DUTY), 0);
    assert_eq!(fan.apply_duty(1000), Ok(()));
    assert_eq!(mmio.reg(PWM_DUTY), 5000);

    mmio.clear_log();
    assert_eq!(fan.apply_duty(500), Ok(()));
    assert_eq!(
        mmio.ops(),
        vec![
            Op::Read(PWM_CTRL),
            Op::Write(PWM_CTRL, PWM_CTRL_INACTIVE_POSITIVE | PWM_CTRL_LOCK_EN),
            Op::Write(PWM_PERIOD, 5000),
            Op::Write(PWM_DUTY, 2500),
            Op::Write(PWM_CTRL, PWM_CTRL_INACTIVE_POSITIVE),
        ]
    );
}

#[test]
fn duty_ns_scaling_bounds() {
    assert_eq!(duty_ns_for_permille(50_000, 0), Ok(0));
    assert_eq!(duty_ns_for_permille(50_000, 1000), Ok(50_000));
    assert_eq!(duty_ns_for_permille(50_000, 300), Ok(15_000));
    assert_eq!(duty_ns_for_permille(50_000, 333), Ok(16_650));
    assert_eq!(duty_ns_for_permille(1, 1000), Ok(1));
    assert_eq!(duty_ns_for_permille(50_000, 1001), Err("rk3588 fan: duty out of range"));
    assert_eq!(duty_ns_for_permille(u64::MAX, 1000), Ok(u64::MAX));
}
