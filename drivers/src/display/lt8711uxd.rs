//! Lontium LT8711UXD DP-to-HDMI 2.0 transparent bridge portable core.
//!
//! Board wiring facts for the Orange Pi 5 Pro:
//! - The LT8711UXD is autonomously configured by resistor straps. R9, R17 and
//!   R27 are unpopulated, which straps MODE_SEL low and leaves the device
//!   invisible on I2C. This core deliberately has no I2C register path.
//! - `vcc3v3_dp` must be held enabled from boot: no modeset starts until the
//!   connector reports connected, the connector cannot report connected until
//!   HPD asserts, and HPD cannot assert until the bridge is powered. Power is
//!   therefore asserted fail-closed at construction and held across DPMS,
//!   unplug and suspend.
//!
//! The bridge is a two-lane DP 1.4 to HDMI 2.0 TMDS converter (no FRL, no 8K).
//! All sink interaction (HPD, EDID over the DP AUX/DDC path, link modeset and
//! DPMS) goes through the safe [`BridgeLink`] trait so the core is host
//! testable, `no_std` compatible and `#![forbid(unsafe_code)]`. No display
//! firmware blob is required.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use port::Result;

use super::edid::{self, Edid, Mode};

pub const COMPATIBLE: &str = "lontium,lt8711uxd";
pub const AUTONOMOUS_STRAP_MODE: bool = true;
pub const R9_R17_R27_UNPOPULATED: bool = true;
pub const I2C_ADDRESS_ABSENT: Option<u8> = None;
pub const SUPPORTS_FRL: bool = false;
pub const SUPPORTS_8K: bool = false;
pub const MAX_PIXEL_CLOCK_KHZ: u32 = 600_000;
pub const MAX_ACTIVE_WIDTH: u32 = 4096;
pub const MAX_ACTIVE_HEIGHT: u32 = 2304;
pub const MAX_DP_LANES: u8 = 2;
pub const DEFAULT_HPD_DEBOUNCE_NS: u64 = 150_000_000;
pub const DEFAULT_POWER_SETTLE_US: u32 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerActiveLevel {
    ActiveHigh,
    ActiveLow,
}

/// GPIO/regulator seam. `high` is the physical line level; active polarity is
/// applied by [`BridgePowerHold`].
pub trait PowerLine {
    fn available(&self) -> bool {
        true
    }
    fn set_level(&mut self, high: bool) -> Result<()>;
    fn delay_us(&mut self, _us: u32) {}
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerHoldConfig {
    pub active_level: PowerActiveLevel,
    pub boot_delay_us: u32,
    pub settle_delay_us: u32,
}

impl PowerHoldConfig {
    pub const fn new(active_level: PowerActiveLevel) -> Self {
        Self {
            active_level,
            boot_delay_us: 0,
            settle_delay_us: DEFAULT_POWER_SETTLE_US,
        }
    }

    pub const fn with_delays(
        active_level: PowerActiveLevel,
        boot_delay_us: u32,
        settle_delay_us: u32,
    ) -> Self {
        Self {
            active_level,
            boot_delay_us,
            settle_delay_us,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerState {
    Off,
    Held,
    Fault,
}

/// Power-enable/hold sequencer: fail-closed, polarity-aware, idempotent.
pub struct BridgePowerHold<L: PowerLine> {
    line: L,
    config: PowerHoldConfig,
    state: PowerState,
    applied: bool,
    enable_ops: u32,
}

impl<L: PowerLine> BridgePowerHold<L> {
    pub const fn new(line: L, config: PowerHoldConfig) -> Self {
        Self {
            line,
            config,
            state: PowerState::Off,
            applied: false,
            enable_ops: 0,
        }
    }

    /// Hold the bridge rail enabled from boot before any HPD/EDID work.
    pub fn hold_from_boot(&mut self) -> Result<()> {
        if self.state == PowerState::Held && self.applied {
            return Ok(());
        }
        if !self.line.available() {
            self.state = PowerState::Fault;
            return Err("lt8711uxd: power enable line unavailable");
        }
        if self.config.boot_delay_us > 0 {
            self.line.delay_us(self.config.boot_delay_us);
        }
        self.ensure_enabled()
    }

    /// Idempotent re-apply: a held rail is not pulsed or delayed again, but
    /// availability is re-checked so a lost rail still fails closed.
    pub fn ensure_enabled(&mut self) -> Result<()> {
        if !self.line.available() {
            self.state = PowerState::Fault;
            self.applied = false;
            return Err("lt8711uxd: power enable line unavailable");
        }
        if self.state == PowerState::Held && self.applied {
            return Ok(());
        }
        let high = match self.config.active_level {
            PowerActiveLevel::ActiveHigh => true,
            PowerActiveLevel::ActiveLow => false,
        };
        if let Err(e) = self.line.set_level(high) {
            self.state = PowerState::Fault;
            return Err(e);
        }
        self.state = PowerState::Held;
        self.applied = true;
        self.enable_ops = self.enable_ops.wrapping_add(1);
        if self.config.settle_delay_us > 0 {
            self.line.delay_us(self.config.settle_delay_us);
        }
        Ok(())
    }

    pub const fn state(&self) -> PowerState {
        self.state
    }

    pub fn is_held(&self) -> bool {
        self.state == PowerState::Held && self.applied
    }

    pub const fn enable_ops(&self) -> u32 {
        self.enable_ops
    }

    pub const fn config(&self) -> PowerHoldConfig {
        self.config
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeState {
    Disconnected,
    Connected,
    EdidReady,
    Active,
    DpmsOff,
    Suspended,
    SafeMode,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeEvent {
    Connected,
    Disconnected,
    EdidChanged,
    Reprobed,
    SafeModeEntered,
    Recovered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeCaps {
    pub max_pixel_clock_khz: u32,
    pub max_width: u32,
    pub max_height: u32,
    pub max_dp_lanes: u8,
    pub supports_frl: bool,
    pub supports_8k: bool,
    pub autonomous_strap_mode: bool,
    pub i2c_address: Option<u8>,
}

pub const fn capabilities() -> BridgeCaps {
    BridgeCaps {
        max_pixel_clock_khz: MAX_PIXEL_CLOCK_KHZ,
        max_width: MAX_ACTIVE_WIDTH,
        max_height: MAX_ACTIVE_HEIGHT,
        max_dp_lanes: MAX_DP_LANES,
        supports_frl: SUPPORTS_FRL,
        supports_8k: SUPPORTS_8K,
        autonomous_strap_mode: AUTONOMOUS_STRAP_MODE,
        i2c_address: I2C_ADDRESS_ABSENT,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgeConfig {
    pub hpd_debounce_ns: u64,
    pub power: PowerHoldConfig,
}

impl BridgeConfig {
    pub const fn new(power: PowerHoldConfig) -> Self {
        Self {
            hpd_debounce_ns: DEFAULT_HPD_DEBOUNCE_NS,
            power,
        }
    }
}

/// Sink/link operations provided by the DP core or a host mock.
pub trait BridgeLink {
    fn hpd_raw(&self) -> bool;
    fn read_edid(&mut self) -> Result<Vec<u8>>;
    fn set_mode(&mut self, mode: &Mode) -> Result<()>;
    fn clear_mode(&mut self) -> Result<()> {
        Ok(())
    }
    fn set_dpms(&mut self, _on: bool) -> Result<()> {
        Ok(())
    }
    fn suspend(&mut self) -> Result<()> {
        Ok(())
    }
    fn resume(&mut self, _now_ns: u64) -> Result<()> {
        Ok(())
    }
    fn enter_safe_mode(&mut self) -> Result<()> {
        Ok(())
    }
}

fn validate_timing_limits(mode: &Mode) -> Result<()> {
    mode.validate()?;
    if mode.interlaced {
        return Err("lt8711uxd: interlaced mode unsupported");
    }
    if u32::from(mode.hactive) > MAX_ACTIVE_WIDTH
        || u32::from(mode.vactive) > MAX_ACTIVE_HEIGHT
        || mode.pixel_clock_khz > MAX_PIXEL_CLOCK_KHZ
    {
        return Err("lt8711uxd: mode exceeds HDMI 2.0 TMDS limit (8K/FRL unsupported)");
    }
    if mode.hfp % 2 != 0 {
        return Err("lt8711uxd: hfp must be 2-pixel aligned");
    }
    if mode.hsync < 9 {
        return Err("lt8711uxd: hsync below minimum 9 pixels");
    }
    if mode.hbp < 16 {
        return Err("lt8711uxd: hbp below minimum 16 pixels");
    }
    Ok(())
}

/// Validate a mode against the LT8711UXD TMDS bridge limits and sink EDID.
pub fn validate_mode(mode: &Mode, edid: &Edid) -> Result<()> {
    validate_timing_limits(mode)?;
    if !edid.supports_mode(mode) {
        return Err("lt8711uxd: mode not supported by edid");
    }
    if let Some(max_mhz) = edid.max_tmds_clock_mhz
        && mode.pixel_clock_khz > u32::from(max_mhz) * 1000
    {
        return Err("lt8711uxd: mode exceeds sink max TMDS clock");
    }
    Ok(())
}

/// Select a bridge-safe initial mode from EDID (prefers 1080p60).
pub fn select_mode(edid: &Edid) -> Option<Mode> {
    edid::select_initial_mode(edid).filter(|mode| validate_mode(mode, edid).is_ok())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BridgeHpdDebouncer {
    debounce_ns: u64,
    stable: bool,
    candidate: bool,
    candidate_since_ns: u64,
}

impl BridgeHpdDebouncer {
    const fn new(debounce_ns: u64) -> Self {
        Self {
            debounce_ns,
            stable: false,
            candidate: false,
            candidate_since_ns: 0,
        }
    }

    fn reset(&mut self, state: bool, now_ns: u64) {
        self.stable = state;
        self.candidate = state;
        self.candidate_since_ns = now_ns;
    }

    fn update(&mut self, raw: bool, now_ns: u64) -> Option<bool> {
        if raw != self.candidate {
            self.candidate = raw;
            self.candidate_since_ns = now_ns;
        }
        if self.candidate != self.stable
            && now_ns.saturating_sub(self.candidate_since_ns) >= self.debounce_ns
        {
            self.stable = self.candidate;
            return Some(self.stable);
        }
        None
    }
}

pub struct Lt8711uxdBridge<L: BridgeLink, P: PowerLine> {
    link: L,
    power: BridgePowerHold<P>,
    config: BridgeConfig,
    debounce: BridgeHpdDebouncer,
    state: BridgeState,
    edid_raw: Option<Vec<u8>>,
    edid: Option<Edid>,
    edid_generation: u32,
    selected_mode: Option<Mode>,
    active_mode: Option<Mode>,
    last_mode: Option<Mode>,
    dpms_on: bool,
    suspended_mode: Option<Mode>,
    suspended_was_active: bool,
    last_error: Option<&'static str>,
}

impl<L: BridgeLink, P: PowerLine> Lt8711uxdBridge<L, P> {
    /// Construct the bridge and hold its power rail enabled from boot. Fails
    /// closed if the enable line/regulator is unavailable.
    pub fn new(link: L, line: P, config: BridgeConfig) -> Result<Self> {
        let mut power = BridgePowerHold::new(line, config.power);
        power.hold_from_boot()?;
        Ok(Self {
            link,
            power,
            config,
            debounce: BridgeHpdDebouncer::new(config.hpd_debounce_ns),
            state: BridgeState::Disconnected,
            edid_raw: None,
            edid: None,
            edid_generation: 0,
            selected_mode: None,
            active_mode: None,
            last_mode: None,
            dpms_on: false,
            suspended_mode: None,
            suspended_was_active: false,
            last_error: None,
        })
    }

    pub fn link(&self) -> &L {
        &self.link
    }

    pub fn link_mut(&mut self) -> &mut L {
        &mut self.link
    }

    pub fn config(&self) -> BridgeConfig {
        self.config
    }

    pub fn state(&self) -> BridgeState {
        self.state
    }

    pub fn last_error(&self) -> Option<&'static str> {
        self.last_error
    }

    pub fn edid(&self) -> Option<&Edid> {
        self.edid.as_ref()
    }

    pub fn edid_raw(&self) -> Option<&[u8]> {
        self.edid_raw.as_deref()
    }

    pub fn edid_generation(&self) -> u32 {
        self.edid_generation
    }

    pub fn selected_mode(&self) -> Option<Mode> {
        self.selected_mode
    }

    pub fn active_mode(&self) -> Option<Mode> {
        self.active_mode
    }

    pub fn dpms_on(&self) -> bool {
        self.dpms_on
    }

    pub fn hpd_stable(&self) -> bool {
        self.debounce.stable
    }

    pub fn power_state(&self) -> PowerState {
        self.power.state()
    }

    pub fn power_held(&self) -> bool {
        self.power.is_held()
    }

    pub fn power_enable_ops(&self) -> u32 {
        self.power.enable_ops()
    }

    pub fn caps(&self) -> BridgeCaps {
        capabilities()
    }

    pub const fn claims_frl(&self) -> bool {
        false
    }

    pub const fn claims_8k(&self) -> bool {
        false
    }

    fn require_power(&mut self) -> Result<()> {
        match self.power.ensure_enabled() {
            Ok(()) => Ok(()),
            Err(e) => {
                self.last_error = Some(e);
                self.active_mode = None;
                self.dpms_on = false;
                self.state = BridgeState::SafeMode;
                Err(e)
            }
        }
    }

    fn read_sink_edid(&mut self) -> Result<(Vec<u8>, Edid)> {
        let raw = self.link.read_edid()?;
        let edid = edid::parse(&raw)?;
        Ok((raw, edid))
    }

    fn store_edid(&mut self, raw: Vec<u8>, edid: Edid) -> bool {
        let changed = self.edid_raw.as_deref() != Some(raw.as_slice());
        if changed {
            self.edid_generation = self.edid_generation.wrapping_add(1);
        }
        self.selected_mode = select_mode(&edid);
        self.edid_raw = Some(raw);
        self.edid = Some(edid);
        changed
    }

    fn clear_sink_state(&mut self) {
        self.edid_raw = None;
        self.edid = None;
        self.selected_mode = None;
        self.active_mode = None;
        self.last_mode = None;
        self.dpms_on = false;
        self.suspended_mode = None;
        self.suspended_was_active = false;
    }

    fn enter_safe_mode_err(&mut self, err: &'static str) {
        let _ = self.link.enter_safe_mode();
        self.active_mode = None;
        self.dpms_on = false;
        self.state = BridgeState::SafeMode;
        self.last_error = Some(err);
    }

    pub fn enter_safe_mode(&mut self) {
        self.enter_safe_mode_err("lt8711uxd: safe mode");
    }

    fn disconnect_cleanup(&mut self) {
        if matches!(self.state, BridgeState::Active | BridgeState::DpmsOff) {
            let _ = self.link.set_dpms(false);
            let _ = self.link.clear_mode();
        }
        self.clear_sink_state();
        self.state = BridgeState::Disconnected;
    }

    pub fn poll_hotplug(&mut self, now_ns: u64) -> Result<Option<BridgeEvent>> {
        self.require_power()?;
        if self.state == BridgeState::Suspended {
            return Ok(None);
        }
        let raw = self.link.hpd_raw();
        let Some(stable) = self.debounce.update(raw, now_ns) else {
            return Ok(None);
        };
        if !stable {
            self.disconnect_cleanup();
            return Ok(Some(BridgeEvent::Disconnected));
        }
        let was_active = matches!(self.state, BridgeState::Active | BridgeState::DpmsOff);
        match self.read_sink_edid() {
            Ok((raw_bytes, edid)) => {
                let changed = self.store_edid(raw_bytes, edid);
                if changed && was_active {
                    let _ = self.link.set_dpms(false);
                    let _ = self.link.clear_mode();
                    self.active_mode = None;
                    self.dpms_on = false;
                    self.state = BridgeState::EdidReady;
                    return Ok(Some(BridgeEvent::EdidChanged));
                }
                if !was_active {
                    self.state = BridgeState::EdidReady;
                }
                Ok(Some(BridgeEvent::Connected))
            }
            Err(e) => {
                self.enter_safe_mode_err(e);
                Err(e)
            }
        }
    }

    pub fn reprobe(&mut self) -> Result<Option<BridgeEvent>> {
        self.require_power()?;
        if self.state == BridgeState::Suspended {
            return Err("lt8711uxd: suspended");
        }
        if !self.link.hpd_raw() {
            self.disconnect_cleanup();
            return Ok(Some(BridgeEvent::Disconnected));
        }
        let was_active = matches!(self.state, BridgeState::Active | BridgeState::DpmsOff);
        match self.read_sink_edid() {
            Ok((raw_bytes, edid)) => {
                let changed = self.edid_raw.as_deref() != Some(raw_bytes.as_slice());
                let had_edid = self.edid.is_some();
                self.store_edid(raw_bytes, edid);
                if changed {
                    if was_active {
                        let _ = self.link.set_dpms(false);
                        let _ = self.link.clear_mode();
                        self.active_mode = None;
                        self.dpms_on = false;
                        self.state = BridgeState::EdidReady;
                    } else {
                        self.state = BridgeState::EdidReady;
                    }
                    Ok(Some(BridgeEvent::EdidChanged))
                } else if !had_edid {
                    self.state = BridgeState::EdidReady;
                    Ok(Some(BridgeEvent::Reprobed))
                } else {
                    Ok(None)
                }
            }
            Err(e) => {
                self.enter_safe_mode_err(e);
                Err(e)
            }
        }
    }

    pub fn modeset(&mut self, mode: Mode) -> Result<()> {
        self.require_power()?;
        if self.state == BridgeState::Suspended {
            return Err("lt8711uxd: suspended");
        }
        if !self.link.hpd_raw() {
            return Err("lt8711uxd: no hotplug");
        }
        {
            let edid = self.edid.as_ref().ok_or("lt8711uxd: no sink edid")?;
            validate_mode(&mode, edid)?;
        }
        self.selected_mode = Some(mode);
        self.last_mode = Some(mode);
        if self.state == BridgeState::DpmsOff
            && let Err(e) = self.link.set_dpms(true)
        {
            self.enter_safe_mode_err(e);
            return Err(e);
        }
        match self.link.set_mode(&mode) {
            Ok(()) => {
                self.active_mode = Some(mode);
                self.selected_mode = Some(mode);
                self.dpms_on = true;
                self.state = BridgeState::Active;
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                self.enter_safe_mode_err(e);
                Err(e)
            }
        }
    }

    pub fn set_dpms(&mut self, on: bool) -> Result<()> {
        self.require_power()?;
        if self.state == BridgeState::Suspended {
            return Err("lt8711uxd: suspended");
        }
        if on {
            if self.state == BridgeState::Active && self.dpms_on {
                return Ok(());
            }
            match self.state {
                BridgeState::DpmsOff => match self.link.set_dpms(true) {
                    Ok(()) => {
                        self.state = BridgeState::Active;
                        self.dpms_on = true;
                        self.last_error = None;
                        Ok(())
                    }
                    Err(e) => {
                        self.enter_safe_mode_err(e);
                        Err(e)
                    }
                },
                BridgeState::EdidReady
                | BridgeState::Connected
                | BridgeState::Disconnected
                | BridgeState::Active => {
                    self.dpms_on = true;
                    Ok(())
                }
                BridgeState::SafeMode => Err("lt8711uxd: safe mode"),
                BridgeState::Suspended => Err("lt8711uxd: suspended"),
            }
        } else {
            match self.state {
                BridgeState::Active => match self.link.set_dpms(false) {
                    Ok(()) => {
                        self.state = BridgeState::DpmsOff;
                        self.dpms_on = false;
                        Ok(())
                    }
                    Err(e) => {
                        self.enter_safe_mode_err(e);
                        Err(e)
                    }
                },
                _ => {
                    self.dpms_on = false;
                    Ok(())
                }
            }
        }
    }

    pub fn suspend(&mut self) -> Result<()> {
        self.require_power()?;
        if self.state == BridgeState::Suspended {
            return Ok(());
        }
        self.suspended_mode = self.active_mode;
        self.suspended_was_active = self.state == BridgeState::Active;
        let res = self.link.suspend();
        // Keep the rail held across suspend; re-apply is idempotent.
        let _ = self.power.ensure_enabled();
        match res {
            Ok(()) => {
                self.active_mode = None;
                self.dpms_on = false;
                self.state = BridgeState::Suspended;
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                self.enter_safe_mode_err(e);
                Err(e)
            }
        }
    }

    pub fn resume(&mut self, now_ns: u64) -> Result<()> {
        self.require_power()?;
        if self.state != BridgeState::Suspended {
            return Err("lt8711uxd: not suspended");
        }
        if let Err(e) = self.link.resume(now_ns) {
            self.enter_safe_mode_err(e);
            return Err(e);
        }
        let raw = self.link.hpd_raw();
        self.debounce.reset(raw, now_ns);
        let saved_mode = self.suspended_mode.take();
        let was_active = self.suspended_was_active;
        self.suspended_was_active = false;
        if !raw {
            self.clear_sink_state();
            self.state = BridgeState::Disconnected;
            self.last_error = None;
            return Ok(());
        }
        match self.read_sink_edid() {
            Ok((raw_bytes, edid)) => {
                self.store_edid(raw_bytes, edid);
                if was_active
                    && let Some(mode) = saved_mode
                    && self
                        .edid
                        .as_ref()
                        .is_some_and(|edid| validate_mode(&mode, edid).is_ok())
                {
                    self.state = BridgeState::EdidReady;
                    self.modeset(mode)?;
                    return Ok(());
                }
                self.active_mode = None;
                self.dpms_on = true;
                self.state = BridgeState::EdidReady;
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                self.enter_safe_mode_err(e);
                Err(e)
            }
        }
    }

    pub fn recover(&mut self, mode: Option<&Mode>) -> Result<()> {
        self.require_power()?;
        if self.state == BridgeState::Suspended {
            return Err("lt8711uxd: suspended");
        }
        if !self.link.hpd_raw() {
            self.disconnect_cleanup();
            return Err("lt8711uxd: no hotplug");
        }
        match self.read_sink_edid() {
            Ok((raw_bytes, edid)) => {
                self.store_edid(raw_bytes, edid);
                let target = mode.copied().or(self.last_mode).or(self.selected_mode);
                let Some(target) = target else {
                    let err = "lt8711uxd: no recovery mode";
                    self.enter_safe_mode_err(err);
                    return Err(err);
                };
                self.state = BridgeState::EdidReady;
                self.active_mode = None;
                self.dpms_on = false;
                self.modeset(target)?;
                self.last_error = None;
                Ok(())
            }
            Err(e) => {
                self.enter_safe_mode_err(e);
                Err(e)
            }
        }
    }
}
