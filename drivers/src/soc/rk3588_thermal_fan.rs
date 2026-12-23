//! RK3588S thermal (TSADC) and PWM fan support.
//!
//! TSADC converts the 7 sensor channels to millidegrees Celsius and programs
//! alarm/shutdown trips. The fan path pairs Rockchip PWM v2/v3 (`pwm2`) with a
//! hysteretic fan curve.

use port::Result;
use port::ras::{RasEvent, RasEventKind, RasSeverity};

pub const RK3588_TSADC_BASE: usize = 0xFEC0_0000;
pub const RK3588_PWM2_BASE: usize = 0xFD8B_0020;
pub const RK3588_PWM_FAN_PERIOD_NS: u64 = 50_000;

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
// RK3588S TSADC
// ---------------------------------------------------------------------------

pub const TSADC_CHANNELS: usize = 7;
pub const TSADC_DATA_MASK: u32 = 0x1FF;

pub const TSADC_USER_CON: usize = 0x00;
pub const TSADC_AUTO_CON: usize = 0x04;
pub const TSADC_INT_EN: usize = 0x08;
pub const TSADC_AUTO_SRC_CON: usize = 0x0C;
pub const TSADC_HT_INT_EN: usize = 0x14;
pub const TSADC_HSHUT_GPIO_INT_EN: usize = 0x18;
pub const TSADC_HSHUT_CRU_INT_EN: usize = 0x1C;
pub const TSADC_INT_PD: usize = 0x24;
pub const TSADC_HSHUT_PD: usize = 0x28;
pub const TSADC_DATA_BASE: usize = 0x2C;
pub const TSADC_COMP_INT_BASE: usize = 0x6C;
pub const TSADC_COMP_SHUT_BASE: usize = 0x10C;
pub const TSADC_HIGHT_INT_DEBOUNCE: usize = 0x14C;
pub const TSADC_HIGHT_TSHUT_DEBOUNCE: usize = 0x150;
pub const TSADC_AUTO_PERIOD: usize = 0x154;
pub const TSADC_AUTO_PERIOD_HT: usize = 0x158;

pub const TSADC_AUTO_EN: u32 = 1 << 0;
pub const TSADC_AUTO_EN_MASK: u32 = 1 << 16;
pub const TSADC_AUTO_TSHUT_POLARITY_HIGH: u32 = 1 << 8;
pub const TSADC_AUTO_TSHUT_POLARITY_MASK: u32 = 1 << 24;
pub const TSADC_AUTO_PERIOD_TIME: u32 = 5000;
pub const TSADC_AUTO_PERIOD_HT_TIME: u32 = 5000;
pub const TSADC_HIGHT_INT_DEBOUNCE_COUNT: u32 = 4;
pub const TSADC_HIGHT_TSHUT_DEBOUNCE_COUNT: u32 = 4;

/// Code-to-temperature table: (ADC code, millidegrees Celsius).
pub const TSADC_CODE_TABLE: [(u32, i32); 5] =
    [(0, -40_000), (215, -40_000), (285, 25_000), (350, 85_000), (395, 125_000)];

/// TSADC channels in register order: top, big0, big1, little, center, GPU, NPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ThermalChannel {
    Top = 0,
    BigCore0 = 1,
    BigCore1 = 2,
    LittleCore = 3,
    Center = 4,
    Gpu = 5,
    Npu = 6,
}

impl ThermalChannel {
    pub const ALL: [ThermalChannel; TSADC_CHANNELS] = [
        Self::Top,
        Self::BigCore0,
        Self::BigCore1,
        Self::LittleCore,
        Self::Center,
        Self::Gpu,
        Self::Npu,
    ];

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_index(index: usize) -> Result<Self> {
        match index {
            0 => Ok(Self::Top),
            1 => Ok(Self::BigCore0),
            2 => Ok(Self::BigCore1),
            3 => Ok(Self::LittleCore),
            4 => Ok(Self::Center),
            5 => Ok(Self::Gpu),
            6 => Ok(Self::Npu),
            _ => Err("rk3588 tsadc: invalid channel"),
        }
    }
}

pub const fn tsadc_data_offset(ch: ThermalChannel) -> usize {
    TSADC_DATA_BASE + ch.index() * 4
}

pub const fn tsadc_comp_int_offset(ch: ThermalChannel) -> usize {
    TSADC_COMP_INT_BASE + ch.index() * 4
}

pub const fn tsadc_comp_shut_offset(ch: ThermalChannel) -> usize {
    TSADC_COMP_SHUT_BASE + ch.index() * 4
}

pub const fn tsadc_src_en(ch: ThermalChannel) -> u32 {
    1u32 << ch.index()
}

pub const fn tsadc_src_mask(ch: ThermalChannel) -> u32 {
    1u32 << (16 + ch.index())
}

/// Convert a raw TSADC channel register value to millidegrees Celsius.
pub fn tsadc_code_to_temp_mc(raw: u32) -> Result<i32> {
    let code = raw & TSADC_DATA_MASK;
    if code < TSADC_CODE_TABLE[1].0 {
        return Err("rk3588 tsadc: invalid adc code");
    }
    if code >= TSADC_CODE_TABLE[TSADC_CODE_TABLE.len() - 1].0 {
        return Ok(TSADC_CODE_TABLE[TSADC_CODE_TABLE.len() - 1].1);
    }
    for pair in TSADC_CODE_TABLE[1..].windows(2) {
        let (code0, temp0) = pair[0];
        let (code1, temp1) = pair[1];
        if code <= code1 {
            let num = i64::from(temp1 - temp0) * i64::from(code - code0);
            let den = i64::from(code1 - code0);
            return Ok(temp0 + (num / den) as i32);
        }
    }
    Ok(TSADC_CODE_TABLE[TSADC_CODE_TABLE.len() - 1].1)
}

/// Convert millidegrees Celsius to a TSADC trip code.
pub fn tsadc_temp_to_code(temp_mc: i32) -> Result<u32> {
    let min_temp = TSADC_CODE_TABLE[0].1;
    let max_temp = TSADC_CODE_TABLE[TSADC_CODE_TABLE.len() - 1].1;
    if !(min_temp..=max_temp).contains(&temp_mc) {
        return Err("rk3588 tsadc: temperature out of range");
    }
    if temp_mc == min_temp {
        return Ok(TSADC_CODE_TABLE[0].0);
    }
    for pair in TSADC_CODE_TABLE[1..].windows(2) {
        let (code0, temp0) = pair[0];
        let (code1, temp1) = pair[1];
        if temp_mc <= temp1 {
            let num = i64::from(code1 - code0) * i64::from(temp_mc - temp0);
            let den = i64::from(temp1 - temp0);
            return Ok(code0 + (num / den) as u32);
        }
    }
    Ok(TSADC_CODE_TABLE[TSADC_CODE_TABLE.len() - 1].0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownPolarity {
    Low,
    High,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShutdownMode {
    Cru,
    Gpio,
}

pub struct RkTsadc<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> RkTsadc<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn set_shutdown_polarity(&self, polarity: ShutdownPolarity) {
        let mut val = TSADC_AUTO_TSHUT_POLARITY_MASK;
        if polarity == ShutdownPolarity::High {
            val |= TSADC_AUTO_TSHUT_POLARITY_HIGH;
        }
        self.mmio.write32(TSADC_AUTO_CON, val);
    }

    pub fn init(&self, polarity: ShutdownPolarity) {
        self.mmio.write32(TSADC_AUTO_PERIOD, TSADC_AUTO_PERIOD_TIME);
        self.mmio.write32(TSADC_AUTO_PERIOD_HT, TSADC_AUTO_PERIOD_HT_TIME);
        self.mmio.write32(TSADC_HIGHT_INT_DEBOUNCE, TSADC_HIGHT_INT_DEBOUNCE_COUNT);
        self.mmio.write32(TSADC_HIGHT_TSHUT_DEBOUNCE, TSADC_HIGHT_TSHUT_DEBOUNCE_COUNT);
        self.set_shutdown_polarity(polarity);
        self.enable();
    }

    pub fn enable(&self) {
        self.mmio.write32(TSADC_AUTO_CON, TSADC_AUTO_EN | TSADC_AUTO_EN_MASK);
    }

    pub fn disable(&self) {
        self.mmio.write32(TSADC_AUTO_CON, TSADC_AUTO_EN_MASK);
    }

    pub fn read_code(&self, ch: ThermalChannel) -> u32 {
        self.mmio.read32(tsadc_data_offset(ch)) & TSADC_DATA_MASK
    }

    pub fn read_temp_mc(&self, ch: ThermalChannel) -> Result<i32> {
        tsadc_code_to_temp_mc(self.mmio.read32(tsadc_data_offset(ch)))
    }

    pub fn read_all_temp_mc(&self) -> [Result<i32>; TSADC_CHANNELS] {
        ThermalChannel::ALL.map(|ch| self.read_temp_mc(ch))
    }

    pub fn set_alarm_temp(&self, ch: ThermalChannel, temp_mc: i32) -> Result<()> {
        let code = tsadc_temp_to_code(temp_mc)?;
        self.mmio.write32(tsadc_comp_int_offset(ch), code);
        self.mmio.write32(TSADC_HT_INT_EN, tsadc_src_en(ch) | tsadc_src_mask(ch));
        Ok(())
    }

    pub fn disable_alarm(&self, ch: ThermalChannel) {
        self.mmio.write32(TSADC_HT_INT_EN, tsadc_src_mask(ch));
    }

    pub fn set_shutdown_mode(&self, ch: ThermalChannel, mode: ShutdownMode) {
        let bit = tsadc_src_en(ch);
        let mask = tsadc_src_mask(ch);
        let (gpio, cru) = match mode {
            ShutdownMode::Gpio => (bit | mask, mask),
            ShutdownMode::Cru => (mask, bit | mask),
        };
        self.mmio.write32(TSADC_HSHUT_GPIO_INT_EN, gpio);
        self.mmio.write32(TSADC_HSHUT_CRU_INT_EN, cru);
    }

    fn write_shutdown_code(&self, ch: ThermalChannel, code: u32) {
        self.mmio.write32(tsadc_comp_shut_offset(ch), code);
        self.mmio.write32(TSADC_AUTO_SRC_CON, tsadc_src_en(ch) | tsadc_src_mask(ch));
    }

    pub fn set_shutdown_temp(&self, ch: ThermalChannel, temp_mc: i32) -> Result<()> {
        let code = tsadc_temp_to_code(temp_mc)?;
        self.write_shutdown_code(ch, code);
        Ok(())
    }

    pub fn configure_shutdown(
        &self,
        ch: ThermalChannel,
        temp_mc: i32,
        mode: ShutdownMode,
    ) -> Result<()> {
        let code = tsadc_temp_to_code(temp_mc)?;
        self.set_shutdown_mode(ch, mode);
        self.write_shutdown_code(ch, code);
        Ok(())
    }

    pub fn ack_irq(&self) {
        let int_pd = self.mmio.read32(TSADC_INT_PD);
        self.mmio.write32(TSADC_INT_PD, int_pd);
        let hshut_pd = self.mmio.read32(TSADC_HSHUT_PD);
        self.mmio.write32(TSADC_HSHUT_PD, hshut_pd & !(1 << 16));
    }
}

// ---------------------------------------------------------------------------
// Rockchip PWM v2/v3 (pwm2)
// ---------------------------------------------------------------------------

pub const PWM_CNT: usize = 0x00;
pub const PWM_PERIOD: usize = 0x04;
pub const PWM_DUTY: usize = 0x08;
pub const PWM_CTRL: usize = 0x0C;

pub const PWM_CTRL_ENABLE: u32 = 1 << 0;
pub const PWM_CTRL_CONTINUOUS: u32 = 1 << 1;
pub const PWM_CTRL_DUTY_POSITIVE: u32 = 1 << 3;
pub const PWM_CTRL_INACTIVE_POSITIVE: u32 = 1 << 4;
pub const PWM_CTRL_POLARITY_MASK: u32 = PWM_CTRL_DUTY_POSITIVE | PWM_CTRL_INACTIVE_POSITIVE;
pub const PWM_CTRL_LOCK_EN: u32 = 1 << 6;
pub const PWM_CTRL_ENABLE_CONF: u32 = PWM_CTRL_ENABLE | PWM_CTRL_CONTINUOUS;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PwmVersion {
    V2,
    V3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PwmPolarity {
    Normal,
    Inverted,
}

impl PwmPolarity {
    const fn ctrl_bits(self) -> u32 {
        match self {
            Self::Normal => PWM_CTRL_DUTY_POSITIVE,
            Self::Inverted => PWM_CTRL_INACTIVE_POSITIVE,
        }
    }
}

pub fn pwm_ns_to_ticks(clk_hz: u32, ns: u64) -> Result<u32> {
    if clk_hz == 0 {
        return Err("rk3588 pwm: zero clock");
    }
    let ticks = (u128::from(clk_hz) * u128::from(ns)) / 1_000_000_000u128;
    Ok(ticks.min(u128::from(u32::MAX)) as u32)
}

pub fn pwm_period_duty_ticks(clk_hz: u32, period_ns: u64, duty_ns: u64) -> Result<(u32, u32)> {
    if clk_hz == 0 {
        return Err("rk3588 pwm: zero clock");
    }
    if period_ns == 0 {
        return Err("rk3588 pwm: zero period");
    }
    if duty_ns > period_ns {
        return Err("rk3588 pwm: duty exceeds period");
    }
    let period = pwm_ns_to_ticks(clk_hz, period_ns)?;
    if period == 0 {
        return Err("rk3588 pwm: period below one tick");
    }
    let duty = pwm_ns_to_ticks(clk_hz, duty_ns)?;
    Ok((period, duty.min(period)))
}

pub struct RkPwm<M: Mmio32> {
    mmio: M,
    version: PwmVersion,
}

impl<M: Mmio32> RkPwm<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio, version: PwmVersion::V2 }
    }

    pub const fn with_version(mmio: M, version: PwmVersion) -> Self {
        Self { mmio, version }
    }

    pub const fn version(&self) -> PwmVersion {
        self.version
    }

    pub fn configure(
        &self,
        clk_hz: u32,
        period_ns: u64,
        duty_ns: u64,
        polarity: PwmPolarity,
    ) -> Result<()> {
        let (period, duty) = pwm_period_duty_ticks(clk_hz, period_ns, duty_ns)?;
        let mut ctrl = self.mmio.read32(PWM_CTRL);
        if self.version == PwmVersion::V3 {
            ctrl |= PWM_CTRL_LOCK_EN;
            self.mmio.write32(PWM_CTRL, ctrl);
        }
        self.mmio.write32(PWM_PERIOD, period);
        self.mmio.write32(PWM_DUTY, duty);
        ctrl = (ctrl & !PWM_CTRL_POLARITY_MASK) | polarity.ctrl_bits();
        if self.version == PwmVersion::V3 {
            ctrl &= !PWM_CTRL_LOCK_EN;
        }
        self.mmio.write32(PWM_CTRL, ctrl);
        Ok(())
    }

    pub fn enable(&self) {
        let ctrl = self.mmio.read32(PWM_CTRL);
        self.mmio.write32(PWM_CTRL, ctrl | PWM_CTRL_ENABLE_CONF);
    }

    pub fn disable(&self) {
        let ctrl = self.mmio.read32(PWM_CTRL);
        self.mmio.write32(PWM_CTRL, ctrl & !PWM_CTRL_ENABLE_CONF);
    }

    pub fn is_enabled(&self) -> bool {
        self.mmio.read32(PWM_CTRL) & PWM_CTRL_ENABLE_CONF == PWM_CTRL_ENABLE_CONF
    }

    pub fn period_ticks(&self) -> u32 {
        self.mmio.read32(PWM_PERIOD)
    }

    pub fn duty_ticks(&self) -> u32 {
        self.mmio.read32(PWM_DUTY)
    }

    pub fn ctrl(&self) -> u32 {
        self.mmio.read32(PWM_CTRL)
    }
}

// ---------------------------------------------------------------------------
// Thermal alarm RAS producer (spec §6.1 kind 3)
// ---------------------------------------------------------------------------

/// Deterministic placeholder local node identity for thermal RAS events.
pub const THERMAL_RAS_SOURCE_NODE_ID: [u8; 16] = *b"rk3588.tsadc\0\0\0\0";

/// Threshold-crossing monitor for one thermal zone/channel.
///
/// Upward crossings emit `ThermalPower` (warning at `warning_mc`, critical at
/// `critical_mc`); steady or repeated readings at the same level emit nothing.
/// Recovery uses the supplied hysteresis before a later crossing re-arms.
pub struct ThermalAlarmMonitor {
    source_node_id: [u8; 16],
    affected_id: u32,
    warning_mc: i32,
    critical_mc: i32,
    hysteresis_mc: i32,
    next_seq: u64,
    level: u8,
}

impl ThermalAlarmMonitor {
    /// Build a monitor for `affected_id` (a channel index or thermal zone).
    pub const fn new(
        source_node_id: [u8; 16],
        affected_id: u32,
        warning_mc: i32,
        critical_mc: i32,
        hysteresis_mc: i32,
    ) -> ThermalAlarmMonitor {
        let critical_mc = if critical_mc < warning_mc { warning_mc } else { critical_mc };
        let hysteresis_mc = if hysteresis_mc < 0 { 0 } else { hysteresis_mc };
        ThermalAlarmMonitor {
            source_node_id,
            affected_id,
            warning_mc,
            critical_mc,
            hysteresis_mc,
            next_seq: 1,
            level: 0,
        }
    }

    /// The affected resource id.
    pub const fn affected_id(&self) -> u32 {
        self.affected_id
    }

    /// Set the affected resource id (for example a TSADC channel index).
    pub fn set_affected_id(&mut self, affected_id: u32) {
        self.affected_id = affected_id;
    }

    /// Feed one temperature sample in millidegrees Celsius.
    pub fn observe(&mut self, temp_mc: i32) -> Option<RasEvent> {
        let level = if temp_mc >= self.critical_mc {
            2
        } else if temp_mc >= self.warning_mc {
            1
        } else {
            0
        };
        if level > self.level {
            self.level = level;
            let event = RasEvent {
                event_kind: RasEventKind::ThermalPower,
                severity: if level >= 2 { RasSeverity::Critical } else { RasSeverity::Warning },
                affected_id: self.affected_id,
                source_node_id: self.source_node_id,
                event_seq: self.next_seq,
                timestamp_ns: 0,
                eta_ns: u64::MAX,
                pid: u32::MAX,
                proc_gen: 0,
            };
            self.next_seq = self.next_seq.saturating_add(1);
            return Some(event);
        }
        if self.level == 2
            && temp_mc <= self.critical_mc.saturating_sub(self.hysteresis_mc)
        {
            self.level = if temp_mc >= self.warning_mc { 1 } else { 0 };
        }
        if self.level == 1
            && temp_mc <= self.warning_mc.saturating_sub(self.hysteresis_mc)
        {
            self.level = 0;
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Hysteretic fan curve
// ---------------------------------------------------------------------------

pub const FAN_DUTY_MAX_PERMILLE: u16 = 1000;
pub const FAN_MAX_CURVE_POINTS: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanCurvePoint {
    pub temp_mc: i32,
    pub duty_permille: u16,
}

impl FanCurvePoint {
    pub const fn new(temp_mc: i32, duty_permille: u16) -> Self {
        Self { temp_mc, duty_permille }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FanCurve {
    points: [FanCurvePoint; FAN_MAX_CURVE_POINTS],
    len: usize,
    hysteresis_mc: u32,
}

impl FanCurve {
    pub fn new(points: &[FanCurvePoint], hysteresis_mc: u32) -> Result<Self> {
        if points.is_empty() {
            return Err("rk3588 fan: empty curve");
        }
        if points.len() > FAN_MAX_CURVE_POINTS {
            return Err("rk3588 fan: curve too long");
        }
        for (i, point) in points.iter().enumerate() {
            if point.duty_permille > FAN_DUTY_MAX_PERMILLE {
                return Err("rk3588 fan: duty out of range");
            }
            if i > 0 {
                let prev = points[i - 1];
                if point.temp_mc <= prev.temp_mc {
                    return Err("rk3588 fan: curve not ascending");
                }
                if point.duty_permille < prev.duty_permille {
                    return Err("rk3588 fan: duty must be non-decreasing");
                }
            }
        }
        let mut stored = [FanCurvePoint::new(0, 0); FAN_MAX_CURVE_POINTS];
        stored[..points.len()].copy_from_slice(points);
        Ok(Self { points: stored, len: points.len(), hysteresis_mc })
    }

    pub fn points(&self) -> &[FanCurvePoint] {
        &self.points[..self.len]
    }

    pub fn hysteresis_mc(&self) -> u32 {
        self.hysteresis_mc
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HysteresisFan {
    curve: FanCurve,
    index: usize,
    duty_permille: u16,
}

impl HysteresisFan {
    pub fn new(curve: FanCurve) -> Self {
        let duty_permille = curve.points()[0].duty_permille;
        Self { curve, index: 0, duty_permille }
    }

    pub fn curve(&self) -> &FanCurve {
        &self.curve
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn duty_permille(&self) -> u16 {
        self.duty_permille
    }

    pub fn reset(&mut self) -> u16 {
        self.index = 0;
        self.duty_permille = self.curve.points()[0].duty_permille;
        self.duty_permille
    }

    pub fn update(&mut self, temp_mc: i32) -> u16 {
        let points = self.curve.points();
        let mut target = 0usize;
        for (i, point) in points.iter().enumerate() {
            if temp_mc >= point.temp_mc {
                target = i;
            }
        }
        if target > self.index {
            self.index = target;
        } else if target < self.index {
            let floor = i64::from(points[self.index].temp_mc) - i64::from(self.curve.hysteresis_mc);
            if i64::from(temp_mc) <= floor {
                self.index = target;
            }
        }
        self.duty_permille = points[self.index].duty_permille;
        self.duty_permille
    }
}

// ---------------------------------------------------------------------------
// PWM fan integration
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PwmFanConfig {
    pub clk_hz: u32,
    pub period_ns: u64,
    pub polarity: PwmPolarity,
    pub version: PwmVersion,
}

impl PwmFanConfig {
    pub const fn new(clk_hz: u32, period_ns: u64) -> Self {
        Self { clk_hz, period_ns, polarity: PwmPolarity::Normal, version: PwmVersion::V2 }
    }

    pub const fn with_polarity(mut self, polarity: PwmPolarity) -> Self {
        self.polarity = polarity;
        self
    }

    pub const fn with_version(mut self, version: PwmVersion) -> Self {
        self.version = version;
        self
    }
}

pub fn duty_ns_for_permille(period_ns: u64, duty_permille: u16) -> Result<u64> {
    if duty_permille > FAN_DUTY_MAX_PERMILLE {
        return Err("rk3588 fan: duty out of range");
    }
    let duty_ns = (u128::from(period_ns) * u128::from(duty_permille)) / 1000u128;
    Ok(duty_ns as u64)
}

pub struct PwmFan<M: Mmio32> {
    pwm: RkPwm<M>,
    fan: HysteresisFan,
    config: PwmFanConfig,
    alarm: ThermalAlarmMonitor,
}

impl<M: Mmio32> PwmFan<M> {
    pub fn new(mmio: M, fan: HysteresisFan, config: PwmFanConfig) -> Result<Self> {
        pwm_period_duty_ticks(config.clk_hz, config.period_ns, 0)?;
        let curve = fan.curve();
        let points = curve.points();
        let warning_mc = if points.len() > 1 { points[1].temp_mc } else { points[0].temp_mc };
        let critical_mc = points[points.len() - 1].temp_mc;
        let alarm = ThermalAlarmMonitor::new(
            THERMAL_RAS_SOURCE_NODE_ID,
            0,
            warning_mc,
            critical_mc,
            curve.hysteresis_mc() as i32,
        );
        Ok(Self { pwm: RkPwm::with_version(mmio, config.version), fan, config, alarm })
    }

    /// The thermal alarm monitor fed by `update`.
    pub fn alarm(&self) -> &ThermalAlarmMonitor {
        &self.alarm
    }

    /// Bind the alarm events to a TSADC channel index.
    pub fn set_ras_channel(&mut self, channel: ThermalChannel) {
        self.alarm.set_affected_id(channel.index() as u32);
    }

    pub fn config(&self) -> PwmFanConfig {
        self.config
    }

    pub fn fan(&self) -> &HysteresisFan {
        &self.fan
    }

    pub fn pwm(&self) -> &RkPwm<M> {
        &self.pwm
    }

    pub fn apply_duty(&self, duty_permille: u16) -> Result<()> {
        let duty_ns = duty_ns_for_permille(self.config.period_ns, duty_permille)?;
        self.pwm.configure(self.config.clk_hz, self.config.period_ns, duty_ns, self.config.polarity)
    }

    pub fn update(&mut self, temp_mc: i32) -> Result<u16> {
        let duty_permille = self.fan.update(temp_mc);
        let alarm = self.alarm.observe(temp_mc);
        self.apply_duty(duty_permille)?;
        if let Some(event) = alarm {
            let _ = port::ras::publish_local_event(event);
        }
        Ok(duty_permille)
    }

    pub fn enable(&self) {
        self.pwm.enable();
    }

    pub fn disable(&self) {
        self.pwm.disable();
    }
}


#[cfg(test)]
mod ras_tests {
    use super::*;

    fn event_fields(event: &RasEvent) -> (u16, u8, u32, u64, u32, u64, u64) {
        (
            event.event_kind as u16,
            event.severity as u8,
            event.affected_id,
            event.event_seq,
            event.pid,
            event.proc_gen,
            event.eta_ns,
        )
    }

    #[test]
    fn thermal_alarm_threshold_crossings_emit_once_and_rearm_after_hysteresis() {
        let source = [0x44; 16];
        let mut monitor = ThermalAlarmMonitor::new(source, ThermalChannel::Gpu.index() as u32, 60_000, 80_000, 5_000);
        assert_eq!(monitor.affected_id(), ThermalChannel::Gpu.index() as u32);
        assert!(monitor.observe(25_000).is_none());
        assert!(monitor.observe(59_999).is_none());

        let warn = monitor.observe(60_000).expect("warning crossing");
        assert_eq!(warn.event_kind, RasEventKind::ThermalPower);
        assert_eq!(warn.severity, RasSeverity::Warning);
        assert_eq!(warn.source_node_id, source);
        assert_eq!(
            event_fields(&warn),
            (3, 1, ThermalChannel::Gpu.index() as u32, 1, u32::MAX, 0, u64::MAX)
        );
        assert_eq!(warn.timestamp_ns, 0);
        assert!(monitor.observe(65_000).is_none(), "repeat warning emits nothing");
        assert!(monitor.observe(79_999).is_none());

        let critical = monitor.observe(80_000).expect("critical crossing");
        assert_eq!(critical.severity, RasSeverity::Critical);
        assert_eq!(critical.event_seq, 2);
        assert!(monitor.observe(90_000).is_none(), "repeat critical emits nothing");
        assert!(monitor.observe(76_000).is_none(), "inside hysteresis band stays critical");
        assert!(monitor.observe(64_000).is_none(), "recovery emits no event");
        assert!(monitor.observe(55_000).is_none(), "drops below warning - hysteresis");
        let warn_again = monitor.observe(60_000).expect("re-armed warning crossing");
        assert_eq!(warn_again.severity, RasSeverity::Warning);
        assert_eq!(warn_again.event_seq, 3);
        assert!(monitor.observe(56_000).is_none(), "still inside warning hysteresis");
        assert!(monitor.observe(54_000).is_none(), "drops below warning - hysteresis");
        let rearmed = monitor.observe(60_000).expect("warning after full reset");
        assert_eq!(rearmed.event_seq, 4);
    }

    #[test]
    fn thermal_alarm_jump_to_critical_emits_one_critical_event() {
        let mut monitor = ThermalAlarmMonitor::new([1; 16], 2, 60_000, 80_000, 5_000);
        let event = monitor.observe(95_000).expect("critical crossing");
        assert_eq!(event.severity, RasSeverity::Critical);
        assert_eq!(event.event_seq, 1);
        assert!(monitor.observe(95_000).is_none());
        assert!(monitor.observe(85_000).is_none());
        assert!(monitor.observe(70_000).is_none());
        assert!(monitor.observe(60_000).is_none(), "critical recovery leaves warning hysteresis");
    }

    #[test]
    fn thermal_alarm_ignores_healthy_and_respects_affected_override() {
        let mut monitor = ThermalAlarmMonitor::new([2; 16], 0, 60_000, 80_000, 5_000);
        monitor.set_affected_id(9);
        assert!(monitor.observe(-40_000).is_none());
        assert!(monitor.observe(10_000).is_none());
        let event = monitor.observe(60_000).unwrap();
        assert_eq!(event.affected_id, 9);
    }

    #[test]
    fn pwm_fan_update_feeds_the_thermal_alarm_monitor() {
        let mmio = RkTestMmio;
        let curve = FanCurve::new(
            &[
                FanCurvePoint::new(0, 0),
                FanCurvePoint::new(50_000, 300),
                FanCurvePoint::new(70_000, 1000),
            ],
            5_000,
        )
        .unwrap();
        let mut fan = PwmFan::new(mmio, HysteresisFan::new(curve), PwmFanConfig::new(100_000_000, 50_000)).unwrap();
        let _ = fan.update(25_000).unwrap();
        let _ = fan.update(55_000).unwrap();
        let _ = fan.update(80_000).unwrap();
        assert_eq!(fan.fan().index(), 2);
    }

    struct RkTestMmio;

    impl Mmio32 for RkTestMmio {
        fn read32(&self, _off: usize) -> u32 {
            0
        }
        fn write32(&self, _off: usize, _val: u32) {}
    }
}
