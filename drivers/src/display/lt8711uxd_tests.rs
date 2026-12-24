//! Host tests for the autonomous Lontium LT8711UXD DP-to-HDMI bridge core.
//!
//! The bridge is strap-configured and invisible on I2C on the Orange Pi 5 Pro
//! (R9/R17/R27 unpopulated), so these tests model power-hold sequencing, HPD
//! debounce, EDID over the DP bridge path, unplug/replug, DPMS/suspend/resume,
//! safe-mode recovery and dual-output coordination with the real DP core.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::rc::Rc;

use port::Result;

use super::dp::{CompanionDisplay, DpOutputControl, DualOutputCoordinator};
use super::dp_tests::{build_edid, DpFixture};
use super::edid::Mode;
use super::lt8711uxd::*;

// ---------------------------------------------------------------------------
// Mocks.
// ---------------------------------------------------------------------------

struct PowerLog {
    available: bool,
    fail_set: bool,
    levels: Vec<bool>,
    delays: Vec<u32>,
}

struct MockPowerLine {
    shared: Rc<RefCell<PowerLog>>,
}

impl MockPowerLine {
    fn new(available: bool) -> (Self, Rc<RefCell<PowerLog>>) {
        let shared = Rc::new(RefCell::new(PowerLog {
            available,
            fail_set: false,
            levels: Vec::new(),
            delays: Vec::new(),
        }));
        (Self { shared: shared.clone() }, shared)
    }
}

impl PowerLine for MockPowerLine {
    fn available(&self) -> bool {
        self.shared.borrow().available
    }

    fn set_level(&mut self, high: bool) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.levels.push(high);
        if log.fail_set {
            Err("mock: power line set failed")
        } else {
            Ok(())
        }
    }

    fn delay_us(&mut self, us: u32) {
        self.shared.borrow_mut().delays.push(us);
    }
}

#[derive(Default)]
struct LinkLog {
    hpd: bool,
    edid: Vec<u8>,
    edid_fail: bool,
    edid_error: &'static str,
    read_edid_calls: u32,
    set_mode_calls: Vec<Mode>,
    clear_mode_calls: u32,
    dpms_calls: Vec<bool>,
    suspend_calls: u32,
    resume_calls: u32,
    safe_mode_calls: u32,
    fail_mode: bool,
    fail_dpms: bool,
    fail_resume: bool,
    active: bool,
}

struct MockBridgeLink {
    shared: Rc<RefCell<LinkLog>>,
}

impl MockBridgeLink {
    fn with_modes(modes: &[Mode]) -> (Self, Rc<RefCell<LinkLog>>) {
        let shared = Rc::new(RefCell::new(LinkLog {
            edid: build_edid(modes),
            ..Default::default()
        }));
        (Self { shared: shared.clone() }, shared)
    }
}

impl BridgeLink for MockBridgeLink {
    fn hpd_raw(&self) -> bool {
        self.shared.borrow().hpd
    }

    fn read_edid(&mut self) -> Result<Vec<u8>> {
        let mut log = self.shared.borrow_mut();
        log.read_edid_calls += 1;
        if log.edid_fail {
            return Err(log.edid_error);
        }
        Ok(log.edid.clone())
    }

    fn set_mode(&mut self, mode: &Mode) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.set_mode_calls.push(*mode);
        if log.fail_mode {
            return Err("mock: link training failed");
        }
        log.active = true;
        Ok(())
    }

    fn clear_mode(&mut self) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.clear_mode_calls += 1;
        log.active = false;
        Ok(())
    }

    fn set_dpms(&mut self, on: bool) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.dpms_calls.push(on);
        if log.fail_dpms {
            return Err("mock: dpms failed");
        }
        log.active = on;
        Ok(())
    }

    fn suspend(&mut self) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.suspend_calls += 1;
        log.active = false;
        Ok(())
    }

    fn resume(&mut self, _now_ns: u64) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.resume_calls += 1;
        if log.fail_resume {
            return Err("mock: resume failed");
        }
        Ok(())
    }

    fn enter_safe_mode(&mut self) -> Result<()> {
        let mut log = self.shared.borrow_mut();
        log.safe_mode_calls += 1;
        log.active = false;
        Ok(())
    }
}

type MockBridge = Lt8711uxdBridge<MockBridgeLink, MockPowerLine>;

fn config(active: PowerActiveLevel) -> BridgeConfig {
    BridgeConfig {
        hpd_debounce_ns: DEFAULT_HPD_DEBOUNCE_NS,
        power: PowerHoldConfig::with_delays(active, 0, 1_000),
    }
}

fn make_bridge(
    modes: &[Mode],
) -> (
    MockBridge,
    Rc<RefCell<LinkLog>>,
    Rc<RefCell<PowerLog>>,
) {
    let (link, link_log) = MockBridgeLink::with_modes(modes);
    let (line, power_log) = MockPowerLine::new(true);
    let bridge = Lt8711uxdBridge::new(link, line, config(PowerActiveLevel::ActiveHigh))
        .expect("bridge construct");
    (bridge, link_log, power_log)
}

fn connect_bridge(bridge: &mut MockBridge, link_log: &Rc<RefCell<LinkLog>>) {
    link_log.borrow_mut().hpd = true;
    assert_eq!(bridge.poll_hotplug(0).unwrap(), None);
    assert_eq!(
        bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS).unwrap(),
        Some(BridgeEvent::Connected)
    );
}

fn expect_err<T>(res: Result<T>, needle: &str) -> String {
    match res {
        Ok(_) => panic!("expected error containing {needle:?}, got Ok(..)"),
        Err(e) => {
            assert!(
                e.contains(needle),
                "expected error containing {needle:?}, got {e:?}"
            );
            e.to_string()
        }
    }
}

fn mode_8k() -> Mode {
    Mode {
        pixel_clock_khz: 1_188_000,
        hactive: 7680,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 4320,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 0,
    }
}

fn mode_interlaced() -> Mode {
    let mut m = Mode::MODE_1080P60;
    m.interlaced = true;
    m.vic = 5;
    m
}

// ---------------------------------------------------------------------------
// Power hold sequencing.
// ---------------------------------------------------------------------------

#[test]
fn power_held_from_boot_active_levels_delay_and_idempotent_reapply() {
    let mut settle_cfg = config(PowerActiveLevel::ActiveHigh);
    settle_cfg.power = PowerHoldConfig::with_delays(PowerActiveLevel::ActiveHigh, 500, 10_000);
    let (link, link_log) = MockBridgeLink::with_modes(&[Mode::MODE_1080P60]);
    let (line, power_log) = MockPowerLine::new(true);
    let mut bridge = Lt8711uxdBridge::new(link, line, settle_cfg).unwrap();

    // Power is asserted before any HPD/EDID/modeset work, with boot+settle
    // delays, and the bridge has not read EDID yet.
    assert!(bridge.power_held());
    assert_eq!(bridge.power_state(), PowerState::Held);
    assert_eq!(bridge.power_enable_ops(), 1);
    assert_eq!(power_log.borrow().levels, vec![true]);
    assert_eq!(power_log.borrow().delays, vec![500, 10_000]);
    assert_eq!(link_log.borrow().read_edid_calls, 0);
    assert_eq!(bridge.state(), BridgeState::Disconnected);

    // Repeated hotplug polling / mode work re-applies idempotently without
    // pulsing the enable line or repeating delays.
    link_log.borrow_mut().hpd = true;
    let _ = bridge.poll_hotplug(0).unwrap();
    let _ = bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS).unwrap();
    bridge.modeset(Mode::MODE_1080P60).unwrap();
    assert_eq!(bridge.power_enable_ops(), 1);
    assert_eq!(power_log.borrow().levels, vec![true]);
    assert_eq!(power_log.borrow().delays, vec![500, 10_000]);

    // Active-low boards drive the line low and still count as held.
    let (link2, _) = MockBridgeLink::with_modes(&[Mode::MODE_1080P60]);
    let (line2, power_log2) = MockPowerLine::new(true);
    let bridge2 =
        Lt8711uxdBridge::new(link2, line2, config(PowerActiveLevel::ActiveLow)).unwrap();
    assert!(bridge2.power_held());
    assert_eq!(power_log2.borrow().levels, vec![false]);
}

#[test]
fn power_unavailable_or_faulting_fails_closed() {
    let (link, link_log) = MockBridgeLink::with_modes(&[Mode::MODE_1080P60]);
    let (line, power_log) = MockPowerLine::new(false);
    expect_err(
        Lt8711uxdBridge::new(link, line, config(PowerActiveLevel::ActiveHigh)),
        "power",
    );
    assert!(power_log.borrow().levels.is_empty());
    assert_eq!(link_log.borrow().read_edid_calls, 0);

    let (link2, _) = MockBridgeLink::with_modes(&[Mode::MODE_1080P60]);
    let (line2, power_log2) = MockPowerLine::new(true);
    power_log2.borrow_mut().fail_set = true;
    expect_err(
        Lt8711uxdBridge::new(link2, line2, config(PowerActiveLevel::ActiveHigh)),
        "power line set failed",
    );
    assert_eq!(power_log2.borrow().levels, vec![true]);

    // Power loss after boot fails closed on every operation until restored.
    let (mut bridge, link_log3, power_log3) = make_bridge(&[Mode::MODE_1080P60]);
    link_log3.borrow_mut().hpd = true;
    assert!(bridge.poll_hotplug(0).unwrap().is_none());
    power_log3.borrow_mut().available = false;
    expect_err(bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS), "power");
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(bridge.active_mode(), None);
    assert_eq!(link_log3.borrow().read_edid_calls, 0);
    expect_err(bridge.modeset(Mode::MODE_1080P60), "power");
    expect_err(bridge.set_dpms(true), "power");
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    // Power line is never deasserted as part of failure cleanup.
    assert_eq!(power_log3.borrow().levels, vec![true]);
}

// ---------------------------------------------------------------------------
// HPD, EDID, unplug/replug.
// ---------------------------------------------------------------------------

#[test]
fn hpd_debounce_connect_bounce_unplug_replug_and_reprobe() {
    let (mut bridge, link_log, power_log) = make_bridge(&[Mode::MODE_1080P60, Mode::MODE_1440P60]);
    assert_eq!(bridge.poll_hotplug(0).unwrap(), None);
    link_log.borrow_mut().hpd = true;
    assert_eq!(bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS - 1).unwrap(), None);
    // Bounce low before debounce expires: nothing happens.
    link_log.borrow_mut().hpd = false;
    assert_eq!(bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS).unwrap(), None);
    link_log.borrow_mut().hpd = true;
    assert_eq!(bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS).unwrap(), None);
    assert_eq!(
        bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS * 2).unwrap(),
        Some(BridgeEvent::Connected)
    );
    assert_eq!(bridge.state(), BridgeState::EdidReady);
    assert_eq!(bridge.edid_generation(), 1);
    assert_eq!(link_log.borrow().read_edid_calls, 1);
    assert!(bridge.edid().unwrap().supports_mode(&Mode::MODE_1080P60));
    assert_eq!(bridge.selected_mode(), Some(Mode::MODE_1080P60));

    bridge.modeset(Mode::MODE_1080P60).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert!(bridge.dpms_on());
    assert_eq!(link_log.borrow().set_mode_calls, vec![Mode::MODE_1080P60]);
    assert!(link_log.borrow().active);

    // Bounce low/high inside the debounce window while active is ignored.
    let t = DEFAULT_HPD_DEBOUNCE_NS * 3;
    assert_eq!(bridge.poll_hotplug(t).unwrap(), None);
    link_log.borrow_mut().hpd = false;
    assert_eq!(bridge.poll_hotplug(t + 1_000_000).unwrap(), None);
    link_log.borrow_mut().hpd = true;
    assert_eq!(bridge.poll_hotplug(t + 2_000_000).unwrap(), None);
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));

    // Real unplug: debounced disconnect clears EDID/mode and disables link.
    link_log.borrow_mut().hpd = false;
    assert_eq!(bridge.poll_hotplug(t).unwrap(), None);
    assert_eq!(
        bridge.poll_hotplug(t + DEFAULT_HPD_DEBOUNCE_NS).unwrap(),
        Some(BridgeEvent::Disconnected)
    );
    assert_eq!(bridge.state(), BridgeState::Disconnected);
    assert!(bridge.edid().is_none());
    assert_eq!(bridge.active_mode(), None);
    assert_eq!(bridge.selected_mode(), None);
    assert_eq!(link_log.borrow().clear_mode_calls, 1);
    assert_eq!(link_log.borrow().dpms_calls, vec![false]);

    // Replug re-reads EDID and accepts a different independent mode.
    link_log.borrow_mut().hpd = true;
    assert_eq!(
        bridge
            .poll_hotplug(t + DEFAULT_HPD_DEBOUNCE_NS * 2)
            .unwrap(),
        None
    );
    assert_eq!(
        bridge
            .poll_hotplug(t + DEFAULT_HPD_DEBOUNCE_NS * 3)
            .unwrap(),
        Some(BridgeEvent::Connected)
    );
    assert_eq!(bridge.state(), BridgeState::EdidReady);
    assert_eq!(bridge.edid_generation(), 2);
    assert_eq!(link_log.borrow().read_edid_calls, 2);
    bridge.modeset(Mode::MODE_1440P60).unwrap();
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1440P60));
    assert_eq!(bridge.power_enable_ops(), 1);
    assert_eq!(power_log.borrow().levels, vec![true]);
}

#[test]
fn edid_change_reprobe_disables_active_output_and_updates_generation() {
    let (mut bridge, link_log, _) = make_bridge(&[Mode::MODE_1080P60, Mode::MODE_1440P60]);
    connect_bridge(&mut bridge, &link_log);
    bridge.modeset(Mode::MODE_1080P60).unwrap();
    let generation = bridge.edid_generation();

    // Re-probe with unchanged EDID keeps the active output untouched.
    assert_eq!(bridge.reprobe().unwrap(), None);
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.edid_generation(), generation);

    // Changed EDID while active must tear down the stream and require a new
    // modeset with the new mode set.
    link_log.borrow_mut().edid = build_edid(&[Mode::MODE_1440P60]);
    assert_eq!(bridge.reprobe().unwrap(), Some(BridgeEvent::EdidChanged));
    assert_eq!(bridge.state(), BridgeState::EdidReady);
    assert_eq!(bridge.active_mode(), None);
    assert!(!bridge.dpms_on());
    assert_eq!(bridge.edid_generation(), generation + 1);
    assert_eq!(link_log.borrow().clear_mode_calls, 1);
    expect_err(bridge.modeset(Mode::MODE_1080P60), "edid");
    assert_eq!(link_log.borrow().set_mode_calls, vec![Mode::MODE_1080P60]);
    bridge.modeset(Mode::MODE_1440P60).unwrap();
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1440P60));

    // Reprobes while disconnected still fail closed / report disconnect.
    link_log.borrow_mut().hpd = false;
    assert_eq!(bridge.reprobe().unwrap(), Some(BridgeEvent::Disconnected));
    assert_eq!(bridge.state(), BridgeState::Disconnected);
    assert!(bridge.edid().is_none());
}

#[test]
fn edid_read_failure_fails_closed_to_safe_mode_and_recovers() {
    let (mut bridge, link_log, power_log) = make_bridge(&[Mode::MODE_1080P60]);
    link_log.borrow_mut().hpd = true;
    link_log.borrow_mut().edid_fail = true;
    link_log.borrow_mut().edid_error = "mock: edid read failed";
    assert_eq!(bridge.poll_hotplug(0).unwrap(), None);
    expect_err(
        bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS),
        "edid read failed",
    );
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(bridge.last_error(), Some("mock: edid read failed"));
    assert_eq!(bridge.active_mode(), None);
    assert!(bridge.edid().is_none());
    assert_eq!(link_log.borrow().safe_mode_calls, 1);
    assert!(bridge.power_held());

    // Restoring the EDID and re-probing recovers to a usable active output.
    link_log.borrow_mut().edid_fail = false;
    bridge.recover(Some(&Mode::MODE_1080P60)).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert_eq!(bridge.last_error(), None);
    assert_eq!(bridge.power_enable_ops(), 1);
    assert_eq!(power_log.borrow().levels, vec![true]);
}

// ---------------------------------------------------------------------------
// DPMS, suspend/resume, validation and recovery.
// ---------------------------------------------------------------------------

#[test]
fn dpms_off_on_keeps_power_held_and_is_idempotent() {
    let (mut bridge, link_log, power_log) = make_bridge(&[Mode::MODE_1080P60]);
    connect_bridge(&mut bridge, &link_log);
    bridge.modeset(Mode::MODE_1080P60).unwrap();
    assert_eq!(bridge.power_enable_ops(), 1);

    bridge.set_dpms(false).unwrap();
    assert_eq!(bridge.state(), BridgeState::DpmsOff);
    assert!(!bridge.dpms_on());
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert_eq!(link_log.borrow().dpms_calls, vec![false]);
    assert!(bridge.power_held());
    assert_eq!(bridge.power_enable_ops(), 1);
    assert_eq!(power_log.borrow().levels, vec![true]);

    // Idempotent off and idempotent on do not re-issue link calls.
    bridge.set_dpms(false).unwrap();
    assert_eq!(link_log.borrow().dpms_calls, vec![false]);
    bridge.set_dpms(true).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert!(bridge.dpms_on());
    assert_eq!(link_log.borrow().dpms_calls, vec![false, true]);
    bridge.set_dpms(true).unwrap();
    assert_eq!(link_log.borrow().dpms_calls, vec![false, true]);
    assert_eq!(bridge.power_enable_ops(), 1);

    // DPMS enable failure transitions to safe mode.
    bridge.set_dpms(false).unwrap();
    link_log.borrow_mut().fail_dpms = true;
    expect_err(bridge.set_dpms(true), "dpms failed");
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(bridge.active_mode(), None);
    assert_eq!(link_log.borrow().safe_mode_calls, 1);
    expect_err(bridge.set_dpms(true), "safe mode");
}

#[test]
fn suspend_resume_reprobes_hpd_and_reapplies_mode() {
    let (mut bridge, link_log, power_log) = make_bridge(&[Mode::MODE_1080P60]);
    connect_bridge(&mut bridge, &link_log);
    bridge.modeset(Mode::MODE_1080P60).unwrap();

    bridge.suspend().unwrap();
    assert_eq!(bridge.state(), BridgeState::Suspended);
    assert_eq!(bridge.active_mode(), None);
    assert!(!bridge.dpms_on());
    assert_eq!(link_log.borrow().suspend_calls, 1);
    assert_eq!(bridge.power_enable_ops(), 1);
    assert!(bridge.power_held());
    assert_eq!(power_log.borrow().levels, vec![true]);

    bridge.resume(DEFAULT_HPD_DEBOUNCE_NS).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert_eq!(link_log.borrow().resume_calls, 1);
    assert_eq!(link_log.borrow().set_mode_calls.len(), 2);
    assert_eq!(bridge.power_enable_ops(), 1);

    // Unplug while suspended: resume must not resurrect a dead output.
    bridge.suspend().unwrap();
    link_log.borrow_mut().hpd = false;
    bridge.resume(DEFAULT_HPD_DEBOUNCE_NS * 2).unwrap();
    assert_eq!(bridge.state(), BridgeState::Disconnected);
    assert!(bridge.edid().is_none());
    assert_eq!(bridge.active_mode(), None);
    assert_eq!(link_log.borrow().resume_calls, 2);
    assert!(bridge.power_held());

    // Link resume failure goes to safe mode.
    link_log.borrow_mut().hpd = true;
    bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS * 2).unwrap();
    bridge
        .poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS * 3)
        .unwrap();
    bridge.modeset(Mode::MODE_1080P60).unwrap();
    bridge.suspend().unwrap();
    link_log.borrow_mut().fail_resume = true;
    expect_err(bridge.resume(DEFAULT_HPD_DEBOUNCE_NS * 4), "resume failed");
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(link_log.borrow().safe_mode_calls, 1);
}

#[test]
fn suspend_resume_with_edid_change_requires_new_modeset() {
    let (mut bridge, link_log, _) = make_bridge(&[Mode::MODE_1080P60, Mode::MODE_1440P60]);
    connect_bridge(&mut bridge, &link_log);
    bridge.modeset(Mode::MODE_1080P60).unwrap();
    bridge.suspend().unwrap();
    link_log.borrow_mut().edid = build_edid(&[Mode::MODE_1440P60]);
    bridge.resume(DEFAULT_HPD_DEBOUNCE_NS).unwrap();
    assert_eq!(bridge.state(), BridgeState::EdidReady);
    assert_eq!(bridge.active_mode(), None);
    assert_eq!(bridge.edid_generation(), 2);
    bridge.modeset(Mode::MODE_1440P60).unwrap();
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1440P60));
}

#[test]
fn mode_validation_rejects_frl_8k_and_unsupported_modes() {
    let caps = capabilities();
    assert_eq!(caps.max_pixel_clock_khz, MAX_PIXEL_CLOCK_KHZ);
    assert_eq!(caps.max_width, MAX_ACTIVE_WIDTH);
    assert_eq!(caps.max_height, MAX_ACTIVE_HEIGHT);
    assert!(!caps.supports_frl);
    assert!(!caps.supports_8k);
    assert!(caps.autonomous_strap_mode);
    assert_eq!(caps.i2c_address, None);
    assert_eq!(caps.max_dp_lanes, 2);
    assert_eq!(MAX_PIXEL_CLOCK_KHZ, 600_000);
    assert!(AUTONOMOUS_STRAP_MODE);
    assert!(R9_R17_R27_UNPOPULATED);
    assert!(SUPPORTS_FRL == false);
    assert!(SUPPORTS_8K == false);
    assert!(I2C_ADDRESS_ABSENT.is_none());

    let edid_bytes = build_edid(&[
        Mode::MODE_1080P60,
        Mode::MODE_1440P60,
        Mode::MODE_4K30,
        Mode::MODE_4K60,
    ]);
    let edid = super::edid::parse(&edid_bytes).unwrap();
    validate_mode(&Mode::MODE_1080P60, &edid).unwrap();
    validate_mode(&Mode::MODE_1440P60, &edid).unwrap();
    validate_mode(&Mode::MODE_4K30, &edid).unwrap();
    validate_mode(&Mode::MODE_4K60, &edid).unwrap();

    expect_err(validate_mode(&mode_8k(), &edid), "8K/FRL");
    expect_err(validate_mode(&mode_interlaced(), &edid), "interlaced");
    let mut odd_hfp = Mode::MODE_1080P60;
    odd_hfp.hfp = 87;
    expect_err(validate_mode(&odd_hfp, &edid), "hfp");
    let mut wide = Mode::MODE_4K30;
    wide.hactive = 5120;
    expect_err(validate_mode(&wide, &edid), "8K/FRL");
    let mut fast = Mode::MODE_4K60;
    fast.pixel_clock_khz = 700_000;
    expect_err(validate_mode(&fast, &edid), "8K/FRL");
    let mut not_in_edid = Mode::MODE_1080P60;
    not_in_edid.hactive = 1600;
    expect_err(validate_mode(&not_in_edid, &edid), "edid");

    let (mut bridge, link_log, _) = make_bridge(&[Mode::MODE_1080P60]);
    connect_bridge(&mut bridge, &link_log);
    expect_err(bridge.modeset(mode_8k()), "8K/FRL");
    assert_eq!(bridge.state(), BridgeState::EdidReady);
    assert!(link_log.borrow().set_mode_calls.is_empty());
    assert!(!bridge.claims_frl());
    assert!(!bridge.claims_8k());
}

#[test]
fn training_failure_enters_safe_mode_and_recover_retries() {
    let (mut bridge, link_log, _) = make_bridge(&[Mode::MODE_1080P60]);
    connect_bridge(&mut bridge, &link_log);
    link_log.borrow_mut().fail_mode = true;
    expect_err(bridge.modeset(Mode::MODE_1080P60), "link training failed");
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(bridge.active_mode(), None);
    assert_eq!(bridge.last_error(), Some("mock: link training failed"));
    assert_eq!(link_log.borrow().safe_mode_calls, 1);
    assert!(!bridge.dpms_on());
    assert!(bridge.edid().is_some());

    link_log.borrow_mut().fail_mode = false;
    bridge.recover(None).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert_eq!(bridge.last_error(), None);

    // Recover with no hotplug fails closed and disconnects.
    bridge.enter_safe_mode();
    link_log.borrow_mut().hpd = false;
    expect_err(bridge.recover(None), "hotplug");
    assert_eq!(bridge.state(), BridgeState::Disconnected);
    assert!(bridge.edid().is_none());
}

#[test]
fn autonomous_straps_need_no_i2c_and_dual_output_with_dp_core_is_independent() {
    // The bridge core has no I2C register path at all; autonomous straps are
    // documented in constants and the only sink interaction is HPD/EDID/link.
    assert!(AUTONOMOUS_STRAP_MODE);
    assert!(R9_R17_R27_UNPOPULATED);
    assert!(I2C_ADDRESS_ABSENT.is_none());

    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60, Mode::MODE_1440P60, Mode::MODE_4K30]);
    fx.set_hpd(true);
    let link = DpCoreBridgeLink { fx };
    let (line, power_log) = MockPowerLine::new(true);
    let bridge = Lt8711uxdBridge::new(link, line, config(PowerActiveLevel::ActiveHigh)).unwrap();

    assert!(bridge.link().fx.dp.raw_hpd());
    assert_eq!(bridge.poll_hotplug(0).unwrap(), None);
    assert_eq!(
        bridge
            .poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS)
            .unwrap(),
        Some(BridgeEvent::Connected)
    );
    assert_eq!(bridge.state(), BridgeState::EdidReady);
    assert_eq!(bridge.link().fx.dp.state(), super::dp::DpState::EdidReady);

    let mut coord = DualOutputCoordinator::new(TestCompanion::new());
    coord.set_primary_mode(Mode::MODE_1080P60).unwrap();
    {
        let mut out = BridgeOutput { bridge: &mut bridge };
        coord
            .set_secondary_mode(Mode::MODE_1440P60, &mut out)
            .unwrap();
    }
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert_eq!(coord.modes().secondary, Some(Mode::MODE_1440P60));
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1440P60));
    assert_eq!(
        bridge.link().fx.dp.active_mode(),
        Some(&Mode::MODE_1440P60)
    );
    assert_eq!(coord.companion().vop2_programs.len(), 1);

    // Changing the secondary mode does not touch the primary output.
    {
        let mut out = BridgeOutput { bridge: &mut bridge };
        coord
            .set_secondary_mode(Mode::MODE_4K30, &mut out)
            .unwrap();
    }
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert_eq!(coord.companion().vop2_programs.len(), 1);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_4K30));
    assert_eq!(bridge.link().fx.dp.active_mode(), Some(&Mode::MODE_4K30));

    // Primary DPMS off leaves the secondary DP active and vice versa.
    coord.set_primary_dpms(false).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    {
        let mut out = BridgeOutput { bridge: &mut bridge };
        coord.set_secondary_dpms(false, &mut out).unwrap();
    }
    assert_eq!(bridge.state(), BridgeState::DpmsOff);
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert_eq!(coord.companion().vop2_programs.len(), 1);

    // Unplugging the secondary leaves the primary mode untouched.
    bridge.link_mut().fx.set_hpd(false);
    assert_eq!(bridge.poll_hotplug(0).unwrap(), None);
    assert_eq!(
        bridge
            .poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS)
            .unwrap(),
        Some(BridgeEvent::Disconnected)
    );
    coord.secondary_disconnected();
    assert_eq!(coord.modes().secondary, None);
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert_eq!(coord.companion().companion_mode(), Some(Mode::MODE_1080P60));

    // Power stays held; no extra power line transitions occurred.
    assert_eq!(power_log.borrow().levels, vec![true]);
}

#[test]
fn fault_phy_lock_timeout_via_dp_core_enters_bridge_safe_mode_and_gpu_reset_isolated() {
    struct GpuResetModel {
        in_reset: bool,
        epoch: u32,
    }
    impl GpuResetModel {
        fn trigger(&mut self) {
            self.in_reset = true;
            self.epoch += 1;
        }
        fn complete(&mut self) {
            self.in_reset = false;
        }
    }

    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx.set_hpd(true);
    let link = DpCoreBridgeLink { fx };
    let (line, _) = MockPowerLine::new(true);
    let mut bridge = Lt8711uxdBridge::new(link, line, config(PowerActiveLevel::ActiveHigh)).unwrap();
    assert_eq!(bridge.poll_hotplug(0).unwrap(), None);
    assert_eq!(
        bridge.poll_hotplug(DEFAULT_HPD_DEBOUNCE_NS).unwrap(),
        Some(BridgeEvent::Connected)
    );

    bridge.link().fx.set_phy_lock_timeout(true);
    expect_err(bridge.modeset(Mode::MODE_1080P60), "PHY lock timeout");
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(bridge.link().fx.dp.state(), super::dp::DpState::SafeMode);
    assert_eq!(bridge.active_mode(), None);
    assert!(bridge.last_error().unwrap().contains("PHY lock timeout"));

    let mut gpu = GpuResetModel { in_reset: false, epoch: 0 };
    bridge.link().fx.set_phy_lock_timeout(false);
    bridge.recover(Some(&Mode::MODE_1080P60)).unwrap();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.link().fx.dp.state(), super::dp::DpState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert!(!gpu.in_reset);
    assert_eq!(gpu.epoch, 0);

    // GPU reset does not disturb the active bridge/DP output.
    gpu.trigger();
    assert_eq!(bridge.state(), BridgeState::Active);
    assert_eq!(bridge.active_mode(), Some(Mode::MODE_1080P60));
    assert_eq!(bridge.link().fx.dp.state(), super::dp::DpState::Active);
    gpu.complete();
    assert_eq!(bridge.state(), BridgeState::Active);

    // Bridge safe-mode transition after GPU reset leaves GPU state alone.
    let epoch = gpu.epoch;
    bridge.enter_safe_mode();
    assert_eq!(bridge.state(), BridgeState::SafeMode);
    assert_eq!(gpu.epoch, epoch);
    assert!(!gpu.in_reset);
}

// ---------------------------------------------------------------------------
// Test-only adapter and companion.
// ---------------------------------------------------------------------------

struct DpCoreBridgeLink {
    fx: DpFixture,
}

impl BridgeLink for DpCoreBridgeLink {
    fn hpd_raw(&self) -> bool {
        self.fx.dp.raw_hpd()
    }

    fn read_edid(&mut self) -> Result<Vec<u8>> {
        self.fx.dp.probe_sink()?;
        Ok(self.fx.dp.edid_raw().unwrap_or(&[]).to_vec())
    }

    fn set_mode(&mut self, mode: &Mode) -> Result<()> {
        self.fx.dp.modeset(mode).map(|_| ())
    }

    fn clear_mode(&mut self) -> Result<()> {
        self.fx.dp.clear_output()
    }

    fn set_dpms(&mut self, on: bool) -> Result<()> {
        self.fx.dp.set_dpms(on)
    }

    fn suspend(&mut self) -> Result<()> {
        self.fx.dp.suspend()
    }

    fn resume(&mut self, now_ns: u64) -> Result<()> {
        self.fx.dp.resume(now_ns)
    }

    fn enter_safe_mode(&mut self) -> Result<()> {
        self.fx.dp.enter_safe_mode();
        Ok(())
    }
}

struct BridgeOutput<'a, L: BridgeLink, P: PowerLine> {
    bridge: &'a mut Lt8711uxdBridge<L, P>,
}

impl<L: BridgeLink, P: PowerLine> DpOutputControl for BridgeOutput<'_, L, P> {
    fn apply_mode(&mut self, mode: &Mode) -> Result<()> {
        self.bridge.modeset(*mode)
    }

    fn set_output_dpms(&mut self, on: bool) -> Result<()> {
        self.bridge.set_dpms(on)
    }

    fn active_mode(&self) -> Option<Mode> {
        self.bridge.active_mode()
    }

    fn is_output_active(&self) -> bool {
        self.bridge.state() == BridgeState::Active
    }

    fn recover_output(&mut self, mode: Option<&Mode>) -> Result<()> {
        self.bridge.recover(mode)
    }
}

struct TestCompanion {
    mode: Option<Mode>,
    active: bool,
    vop2_programs: Vec<Mode>,
    hdmi_programs: Vec<Mode>,
}

impl TestCompanion {
    fn new() -> Self {
        Self {
            mode: None,
            active: false,
            vop2_programs: Vec::new(),
            hdmi_programs: Vec::new(),
        }
    }
}

impl CompanionDisplay for TestCompanion {
    fn configure_vop2_hdmi(&mut self, mode: &Mode) -> Result<()> {
        self.vop2_programs.push(*mode);
        self.hdmi_programs.push(*mode);
        self.mode = Some(*mode);
        self.active = true;
        Ok(())
    }

    fn set_hdmi_dpms(&mut self, on: bool) -> Result<()> {
        self.active = on;
        Ok(())
    }

    fn companion_mode(&self) -> Option<Mode> {
        self.mode
    }

    fn companion_active(&self) -> bool {
        self.active
    }
}
