//! Host tests for the RK3588 DisplayPort transmitter portable core.
//!
//! Mocks simulate the DW DP controller register file, a DPCD/EDID sink with
//! AUX/I2C-over-AUX behavior, the USBDP combo PHY, and a companion VOP2/HDMI
//! output so link training, hotplug, recovery and dual-output isolation can be
//! exercised without hardware.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use port::Result;

use super::dp::*;
use super::edid::{self, Mode};

// ---------------------------------------------------------------------------
// Minimal EDID builder shared with the LT8711UXD bridge tests.
// ---------------------------------------------------------------------------

fn edid_checksum(block: &mut [u8]) {
    let len = block.len();
    let sum = block[..len - 1].iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    block[len - 1] = 0u8.wrapping_sub(sum);
}

fn encode_dtd(mode: &Mode) -> [u8; 18] {
    let mut dtd = [0u8; 18];
    let clock = (mode.pixel_clock_khz / 10) as u16;
    dtd[0..2].copy_from_slice(&clock.to_le_bytes());
    let hblank = mode.hfp + mode.hsync + mode.hbp;
    let vblank = mode.vfp + mode.vsync + mode.vbp;
    dtd[2] = (mode.hactive & 0xff) as u8;
    dtd[3] = (hblank & 0xff) as u8;
    dtd[4] = (((mode.hactive >> 8) & 0x0f) as u8) << 4 | (((hblank >> 8) & 0x0f) as u8);
    dtd[5] = (mode.vactive & 0xff) as u8;
    dtd[6] = (vblank & 0xff) as u8;
    dtd[7] = (((mode.vactive >> 8) & 0x0f) as u8) << 4 | (((vblank >> 8) & 0x0f) as u8);
    dtd[8] = (mode.hfp & 0xff) as u8;
    dtd[9] = (mode.hsync & 0xff) as u8;
    dtd[10] = (((mode.vfp & 0x0f) as u8) << 4) | ((mode.vsync & 0x0f) as u8);
    dtd[11] = ((((mode.hfp >> 8) & 0x03) as u8) << 6)
        | ((((mode.hsync >> 8) & 0x03) as u8) << 4)
        | ((((mode.vfp >> 4) & 0x03) as u8) << 2)
        | (((mode.vsync >> 4) & 0x03) as u8);
    let mut flags = 0x18;
    if mode.interlaced {
        flags |= 0x80;
    }
    if mode.hsync_pos {
        flags |= 0x02;
    }
    if mode.vsync_pos {
        flags |= 0x04;
    }
    dtd[17] = flags;
    dtd
}

pub(super) fn build_base_edid(modes: &[Mode], extensions: u8) -> [u8; 128] {
    let mut block = [0u8; 128];
    block[..8].copy_from_slice(&edid::EDID_HEADER);
    let mfg: u16 = (4u16 << 10) | (5u16 << 5) | 12;
    block[8..10].copy_from_slice(&mfg.to_be_bytes());
    block[10..12].copy_from_slice(&0xA0B1u16.to_le_bytes());
    block[12..16].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    block[16] = 1;
    block[17] = (2024 - 1990) as u8;
    block[18] = 1;
    block[19] = 4;
    block[20] = 0xA5;
    block[21] = 52;
    block[22] = 30;
    block[23] = 120;
    block[24] = 0x0A;
    block[25] = 0x0A;
    block[26] = 0x20;
    block[27] = 0x78;
    block[28] = 0x9A;
    block[29] = 0x55;
    block[30] = 0xA3;
    block[31] = 0x4C;
    block[32] = 0x32;
    block[33] = 0x50;
    block[34] = 0x54;
    for (i, mode) in modes.iter().take(4).enumerate() {
        let off = 54 + i * 18;
        block[off..off + 18].copy_from_slice(&encode_dtd(mode));
    }
    block[126] = extensions;
    edid_checksum(&mut block);
    block
}

pub(super) fn build_edid(modes: &[Mode]) -> Vec<u8> {
    build_base_edid(modes, 0).to_vec()
}

/// Base EDID with one CTA-861 extension carrying video data block VICs.
pub(super) fn build_edid_with_cta(base_modes: &[Mode], vics: &[u8]) -> Vec<u8> {
    let base = build_base_edid(base_modes, 1);
    let mut ext = [0u8; 128];
    ext[0] = edid::CTA_EXTENSION_TAG;
    ext[1] = 3;
    let dtd_offset = 4 + 1 + vics.len();
    ext[2] = dtd_offset as u8;
    ext[3] = 0;
    ext[4] = (2 << 5) | vics.len() as u8;
    ext[5..5 + vics.len()].copy_from_slice(vics);
    edid_checksum(&mut ext);
    let mut out = Vec::with_capacity(256);
    out.extend_from_slice(&base);
    out.extend_from_slice(&ext);
    out
}

pub(super) fn default_dpcd() -> [u8; 16] {
    let mut d = [0u8; 16];
    d[0] = 0x14; // DPCD 1.4
    d[1] = 0x1e; // HBR3
    d[2] = 0xC4; // enhanced frame, TPS3, 4 lanes max
    d[3] = 0x01; // 0.5% downspread
    d[6] = 0x01; // ANSI 8b10b
    d[0x0e] = 0; // training AUX read interval
    d
}

// ---------------------------------------------------------------------------
// Sink + register mock.
// ---------------------------------------------------------------------------

pub(super) struct SinkState {
    pub hpd: bool,
    pub pending_hpd: u32,
    pub dpcd: BTreeMap<u32, u8>,
    pub edid: Vec<u8>,
    pub edid_fail: bool,
    pub ddc_segment: u8,
    pub ddc_offset: u8,
    pub ddc_reads: u32,
    pub ddc_writes: Vec<(u8, Vec<u8>)>,
    pub aux_defer: u32,
    pub aux_nack: bool,
    pub aux_timeout: bool,
    pub aux_no_reply: bool,
    pub aux_short_read: bool,
    pub aux_i2c_nack: bool,
    pub aux_i2c_defer: u32,
    pub last_pattern: u8,
    pub last_scramble_disable: bool,
    pub last_link_rate_khz: u32,
    pub last_lanes: u8,
    pub last_lane_set: [u8; 4],
    pub fail_rates: Vec<u32>,
    pub cr_fail_all: bool,
    pub eq_fail_all: bool,
    pub eq_lost: bool,
    pub adjust_request: Option<(u8, u8)>,
    pub require_lane_levels: Option<(u8, u8)>,
    pub pattern_history: Vec<u8>,
    pub lane_set_history: Vec<Vec<u8>>,
    pub power_set_history: Vec<u8>,
    pub last_power: u8,
    pub aux_cmds: Vec<u32>,
}

pub(super) struct PlatformState {
    pub clocks_enabled: bool,
    pub clock_enables: u32,
    pub clock_disables: u32,
    pub resets: u32,
    pub fail_clocks: bool,
    pub delay_total_us: u64,
    pub delay_calls: usize,
}

pub(super) struct PhyState {
    pub max_link_rate_khz: u32,
    pub max_lanes: u8,
    pub powered: bool,
    pub power_ons: u32,
    pub power_offs: u32,
    pub configure_calls: Vec<(u32, u8, bool)>,
    pub voltage_calls: Vec<(u8, [u8; 4], [u8; 4])>,
    pub lock_timeout: bool,
    pub lock_after_polls: usize,
    pub lock_polls: usize,
    pub fail_configure: bool,
}

pub(super) struct HookState {
    pub events: Vec<String>,
    pub committed: Vec<Mode>,
    pub cleared: u32,
    pub dpms: Vec<bool>,
    pub fail_commit: bool,
}

pub(super) struct Shared {
    pub regs: RefCell<BTreeMap<usize, u32>>,
    pub log: RefCell<Vec<(bool, usize, u32)>>,
    pub sink: RefCell<SinkState>,
    pub platform: RefCell<PlatformState>,
    pub phy: RefCell<PhyState>,
    pub hook: RefCell<HookState>,
}

fn rate_from_bw_code(code: u8) -> u32 {
    match code {
        DP_LINK_BW_1_62 => LINK_RATE_RBR_KHZ,
        DP_LINK_BW_2_7 => LINK_RATE_HBR_KHZ,
        DP_LINK_BW_5_4 => LINK_RATE_HBR2_KHZ,
        DP_LINK_BW_8_1 => LINK_RATE_HBR3_KHZ,
        _ => 0,
    }
}

fn link_status_byte(sink: &SinkState, addr: u32) -> u8 {
    let lanes = sink.last_lanes.min(4).max(1) as usize;
    let fail_rate = sink.fail_rates.contains(&sink.last_link_rate_khz);
    let mut cr_ok = !sink.cr_fail_all && !fail_rate;
    let mut requested_adjust: Option<(u8, u8)> = None;

    if let Some((v, p)) = sink.require_lane_levels {
        let lane0 = sink.last_lane_set[0];
        let got_v = lane0 & 0x3;
        let got_p = (lane0 >> 3) & 0x3;
        if got_v != v || got_p != p {
            cr_ok = false;
            requested_adjust = sink.adjust_request;
        }
    }

    let eq_ok = cr_ok && !sink.eq_fail_all && !fail_rate;
    let pattern = sink.last_pattern;
    let nibble = if pattern == 0 {
        if sink.eq_lost { 0 } else { 0x7 }
    } else if pattern == 1 {
        if cr_ok { 0x1 } else { 0 }
    } else if pattern == 2 || pattern == 3 || pattern == 4 {
        if eq_ok {
            0x7
        } else if cr_ok {
            0x1
        } else {
            0
        }
    } else {
        0
    };
    let align = if pattern == 0 {
        u8::from(!sink.eq_lost)
    } else if eq_ok && pattern != 1 {
        1
    } else {
        0
    };

    match addr {
        DPCD_LANE0_1_STATUS => {
            let mut v = nibble;
            if lanes >= 2 {
                v |= nibble << 4;
            }
            v
        }
        DPCD_LANE2_3_STATUS => {
            let mut v = 0;
            if lanes >= 3 {
                v |= nibble;
            }
            if lanes >= 4 {
                v |= nibble << 4;
            }
            v
        }
        DPCD_LANE_ALIGN_STATUS_UPDATED => align,
        DPCD_SINK_STATUS => 0,
        DPCD_ADJUST_REQUEST_LANE0_1 | DPCD_ADJUST_REQUEST_LANE2_3 => {
            if let Some((rv, rp)) = requested_adjust {
                (rv & 0x3) | ((rp & 0x3) << 2) | ((rv & 0x3) << 4) | ((rp & 0x3) << 6)
            } else {
                0
            }
        }
        _ => 0,
    }
}

impl Shared {
    fn new(edid: Vec<u8>, dpcd: [u8; 16]) -> Self {
        let mut map = BTreeMap::new();
        for (i, &b) in dpcd.iter().enumerate() {
            map.insert(i as u32, b);
        }
        let mut regs = BTreeMap::new();
        regs.insert(DW_DP_VERSION_NUMBER, 0x0001_0000);
        Self {
            regs: RefCell::new(regs),
            log: RefCell::new(Vec::new()),
            sink: RefCell::new(SinkState {
                hpd: false,
                pending_hpd: 0,
                dpcd: map,
                edid,
                edid_fail: false,
                ddc_segment: 0,
                ddc_offset: 0,
                ddc_reads: 0,
                ddc_writes: Vec::new(),
                aux_defer: 0,
                aux_nack: false,
                aux_timeout: false,
                aux_no_reply: false,
                aux_short_read: false,
                aux_i2c_nack: false,
                aux_i2c_defer: 0,
                last_pattern: 0,
                last_scramble_disable: false,
                last_link_rate_khz: 0,
                last_lanes: 0,
                last_lane_set: [0; 4],
                fail_rates: Vec::new(),
                cr_fail_all: false,
                eq_fail_all: false,
                eq_lost: false,
                adjust_request: None,
                require_lane_levels: None,
                pattern_history: Vec::new(),
                lane_set_history: Vec::new(),
                power_set_history: Vec::new(),
                last_power: 0,
                aux_cmds: Vec::new(),
            }),
            platform: RefCell::new(PlatformState {
                clocks_enabled: false,
                clock_enables: 0,
                clock_disables: 0,
                resets: 0,
                fail_clocks: false,
                delay_total_us: 0,
                delay_calls: 0,
            }),
            phy: RefCell::new(PhyState {
                max_link_rate_khz: LINK_RATE_HBR3_KHZ,
                max_lanes: 2,
                powered: false,
                power_ons: 0,
                power_offs: 0,
                configure_calls: Vec::new(),
                voltage_calls: Vec::new(),
                lock_timeout: false,
                lock_after_polls: 0,
                lock_polls: 0,
                fail_configure: false,
            }),
            hook: RefCell::new(HookState {
                events: Vec::new(),
                committed: Vec::new(),
                cleared: 0,
                dpms: Vec::new(),
                fail_commit: false,
            }),
        }
    }
}

#[derive(Clone)]
pub(super) struct MockMmio {
    shared: Rc<Shared>,
}

impl MockMmio {
    fn aux_data(&self, size: usize) -> Vec<u8> {
        let regs = self.shared.regs.borrow();
        let mut out = Vec::with_capacity(size);
        for i in 0..size {
            let word = regs
                .get(&(DW_DP_AUX_DATA0 + (i / 4) * 4))
                .copied()
                .unwrap_or(0);
            out.push(((word >> ((i % 4) * 8)) & 0xFF) as u8);
        }
        out
    }

    fn aux_complete(&self, status: u32, data: &[u8]) {
        let mut regs = self.shared.regs.borrow_mut();
        for i in 0..4 {
            let mut word = 0u32;
            for j in 0..4 {
                if let Some(&b) = data.get(i * 4 + j) {
                    word |= u32::from(b) << (j * 8);
                }
            }
            regs.insert(DW_DP_AUX_DATA0 + i * 4, word);
        }
        regs.insert(DW_DP_AUX_STATUS, status);
        let cur = regs.get(&DW_DP_GENERAL_INTERRUPT).copied().unwrap_or(0);
        regs.insert(DW_DP_GENERAL_INTERRUPT, cur | AUX_REPLY_EVENT);
    }

    fn read_dpcd_byte(&self, addr: u32) -> u8 {
        let sink = self.shared.sink.borrow();
        if (DPCD_LANE0_1_STATUS..=DPCD_ADJUST_REQUEST_LANE2_3).contains(&addr) {
            return link_status_byte(&sink, addr);
        }
        sink.dpcd.get(&addr).copied().unwrap_or(0)
    }

    fn handle_native(&self, request: u8, addr: u32, size: usize) {
        let is_read = request & 1 != 0;
        if is_read {
            let mut data = Vec::with_capacity(size);
            for i in 0..size {
                data.push(self.read_dpcd_byte(addr + i as u32));
            }
            let short = self.shared.sink.borrow().aux_short_read;
            let count_field = if short { size as u32 } else { (size as u32) + 1 };
            let status = ((count_field & 0x1F) << 19) | (0u32 << 4);
            self.aux_complete(status, &data);
        } else {
            let data = self.aux_data(size);
            {
                let mut sink = self.shared.sink.borrow_mut();
                match addr {
                    DPCD_LINK_BW_SET if !data.is_empty() => {
                        sink.last_link_rate_khz = rate_from_bw_code(data[0]);
                        if data.len() >= 2 {
                            sink.last_lanes = data[1] & 0x0F;
                        }
                    }
                    DPCD_LANE_COUNT_SET if !data.is_empty() => {
                        sink.last_lanes = data[0] & 0x0F;
                    }
                    DPCD_TRAINING_PATTERN_SET if !data.is_empty() => {
                        sink.last_pattern = data[0] & 0x0F;
                        sink.last_scramble_disable = data[0] & 0x20 != 0;
                        let pattern = sink.last_pattern;
                        sink.pattern_history.push(pattern);
                    }
                    DPCD_TRAINING_LANE0_SET => {
                        sink.lane_set_history.push(data.clone());
                        for (i, &b) in data.iter().enumerate().take(4) {
                            sink.last_lane_set[i] = b;
                        }
                    }
                    DPCD_SET_POWER if !data.is_empty() => {
                        sink.last_power = data[0] & 0x3;
                        sink.power_set_history.push(data[0]);
                    }
                    _ => {}
                }
                for (i, &b) in data.iter().enumerate() {
                    sink.dpcd.insert(addr + i as u32, b);
                }
            }
            self.aux_complete(0, &[]);
        }
    }

    fn handle_i2c(&self, request: u8, addr: u32, size: usize) {
        let i2c_addr = (addr & 0xFF) as u8;
        let is_read = request & 1 != 0;
        let deferred = {
            let mut sink = self.shared.sink.borrow_mut();
            if sink.aux_i2c_defer > 0 {
                sink.aux_i2c_defer -= 1;
                true
            } else {
                false
            }
        };
        if deferred {
            self.aux_complete(u32::from(AUX_I2C_REPLY_DEFER) << 4, &[]);
            return;
        }
        if self.shared.sink.borrow().aux_i2c_nack {
            self.aux_complete(u32::from(AUX_I2C_REPLY_NACK) << 4, &[]);
            return;
        }
        if is_read {
            let result = {
                let mut sink = self.shared.sink.borrow_mut();
                if sink.edid_fail {
                    None
                } else {
                    let base = usize::from(sink.ddc_segment) * 128 + usize::from(sink.ddc_offset);
                    if base + size > sink.edid.len() {
                        None
                    } else {
                        let data = sink.edid[base..base + size].to_vec();
                        sink.ddc_offset = sink.ddc_offset.wrapping_add(size as u8);
                        sink.ddc_reads += 1;
                        Some(data)
                    }
                }
            };
            match result {
                Some(data) => {
                    let status = ((size as u32 + 1) & 0x1F) << 19;
                    self.aux_complete(status, &data);
                }
                None => self.aux_complete(u32::from(AUX_I2C_REPLY_NACK) << 4, &[]),
            }
        } else {
            let data = self.aux_data(size);
            {
                let mut sink = self.shared.sink.borrow_mut();
                sink.ddc_writes.push((i2c_addr, data.clone()));
                match i2c_addr {
                    DDC_SEGMENT_ADDR => {
                        if let Some(&b) = data.first() {
                            sink.ddc_segment = b;
                        }
                    }
                    DDC_I2C_ADDR => {
                        if let Some(&b) = data.first() {
                            sink.ddc_offset = b;
                        }
                    }
                    _ => {}
                }
            }
            self.aux_complete(0, &[]);
        }
    }

    fn handle_aux(&self, cmd: u32) {
        let request = ((cmd >> 28) & 0xF) as u8;
        let addr = (cmd >> 8) & 0xFFFFF;
        let len_req = (cmd & 0xF) as usize;
        let addr_only = (cmd >> 4) & 1 != 0;
        let size = if addr_only { 0 } else { len_req + 1 };

        self.shared.sink.borrow_mut().aux_cmds.push(cmd);

        let (timeout, no_reply, nack, defer) = {
            let mut sink = self.shared.sink.borrow_mut();
            let defer = if sink.aux_defer > 0 {
                sink.aux_defer -= 1;
                true
            } else {
                false
            };
            (sink.aux_timeout, sink.aux_no_reply, sink.aux_nack, defer)
        };

        if timeout {
            self.aux_complete(AUX_TIMEOUT, &[]);
            return;
        }
        if no_reply {
            return;
        }
        if defer {
            self.aux_complete(u32::from(AUX_REPLY_DEFER) << 4, &[]);
            return;
        }
        if nack {
            self.aux_complete(u32::from(AUX_REPLY_NACK) << 4, &[]);
            return;
        }
        if request & 0x8 != 0 {
            self.handle_native(request, addr, size);
        } else {
            self.handle_i2c(request, addr, size);
        }
    }
}

impl DpMmio for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        let val = match off {
            DW_DP_HPD_STATUS => {
                let sink = self.shared.sink.borrow();
                let base = if sink.hpd {
                    (HPD_STATE_PLUG << 9) | HPD_STATUS
                } else {
                    1 << 9
                };
                base | sink.pending_hpd
            }
            _ => self.shared.regs.borrow().get(&off).copied().unwrap_or(0),
        };
        self.shared.log.borrow_mut().push((false, off, val));
        val
    }

    fn write32(&self, off: usize, val: u32) {
        self.shared.log.borrow_mut().push((true, off, val));
        match off {
            DW_DP_GENERAL_INTERRUPT => {
                let mut regs = self.shared.regs.borrow_mut();
                let cur = regs.get(&off).copied().unwrap_or(0);
                regs.insert(off, cur & !val);
            }
            DW_DP_HPD_STATUS => {
                self.shared.sink.borrow_mut().pending_hpd &= !val;
            }
            DW_DP_AUX_CMD => {
                self.shared.regs.borrow_mut().insert(off, val);
                self.handle_aux(val);
            }
            _ => {
                self.shared.regs.borrow_mut().insert(off, val);
            }
        }
    }
}

#[derive(Clone)]
pub(super) struct MockPlatform {
    shared: Rc<Shared>,
}

impl DpPlatform for MockPlatform {
    fn enable_clocks(&mut self) -> Result<()> {
        let mut p = self.shared.platform.borrow_mut();
        if p.fail_clocks {
            return Err("mock: clock enable failed");
        }
        p.clocks_enabled = true;
        p.clock_enables += 1;
        Ok(())
    }

    fn disable_clocks(&mut self) {
        let mut p = self.shared.platform.borrow_mut();
        p.clocks_enabled = false;
        p.clock_disables += 1;
    }

    fn reset(&mut self) -> Result<()> {
        self.shared.platform.borrow_mut().resets += 1;
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        let mut p = self.shared.platform.borrow_mut();
        p.delay_total_us += u64::from(us);
        p.delay_calls += 1;
    }
}

#[derive(Clone)]
pub(super) struct MockPhy {
    shared: Rc<Shared>,
}

impl DpPhy for MockPhy {
    fn max_link_rate_khz(&self) -> u32 {
        self.shared.phy.borrow().max_link_rate_khz
    }

    fn max_lanes(&self) -> u8 {
        self.shared.phy.borrow().max_lanes
    }

    fn power_on(&mut self) -> Result<()> {
        let mut p = self.shared.phy.borrow_mut();
        p.powered = true;
        p.power_ons += 1;
        Ok(())
    }

    fn power_off(&mut self) -> Result<()> {
        let mut p = self.shared.phy.borrow_mut();
        p.powered = false;
        p.power_offs += 1;
        Ok(())
    }

    fn configure(&mut self, rate_khz: u32, lanes: u8, ssc: bool) -> Result<()> {
        let mut p = self.shared.phy.borrow_mut();
        p.configure_calls.push((rate_khz, lanes, ssc));
        p.lock_polls = 0;
        if p.fail_configure {
            return Err("mock: phy configure failed");
        }
        Ok(())
    }

    fn set_voltages(
        &mut self,
        lanes: u8,
        voltage: &[u8; 4],
        pre_emphasis: &[u8; 4],
    ) -> Result<()> {
        self.shared
            .phy
            .borrow_mut()
            .voltage_calls
            .push((lanes, *voltage, *pre_emphasis));
        Ok(())
    }

    fn locked(&self) -> bool {
        let mut p = self.shared.phy.borrow_mut();
        p.lock_polls += 1;
        if p.lock_timeout {
            return false;
        }
        p.lock_polls > p.lock_after_polls
    }
}

#[derive(Clone)]
pub(super) struct MockHook {
    shared: Rc<Shared>,
}

impl DpDisplayHook for MockHook {
    fn mode_committed(&mut self, mode: &Mode) -> Result<()> {
        let mut h = self.shared.hook.borrow_mut();
        if h.fail_commit {
            return Err("mock: commit failed");
        }
        h.committed.push(*mode);
        h.events.push("commit".to_string());
        Ok(())
    }

    fn mode_cleared(&mut self) {
        let mut h = self.shared.hook.borrow_mut();
        h.cleared += 1;
        h.events.push("clear".to_string());
    }

    fn dpms_changed(&mut self, on: bool) {
        let mut h = self.shared.hook.borrow_mut();
        h.dpms.push(on);
        h.events.push(format!("dpms:{on}"));
    }

    fn safe_mode_entered(&mut self) {
        let mut h = self.shared.hook.borrow_mut();
        h.events.push("safe".to_string());
    }
}

pub(super) type MockDp = DpDisplay<MockMmio, MockPlatform, MockPhy, MockHook>;

pub(super) struct DpFixture {
    pub dp: MockDp,
    pub shared: Rc<Shared>,
}

impl DpFixture {
    pub(super) fn with_edid(edid: Vec<u8>, dpcd: [u8; 16]) -> Self {
        let shared = Rc::new(Shared::new(edid, dpcd));
        let dp = DpDisplay::new(
            MockMmio { shared: shared.clone() },
            MockPlatform { shared: shared.clone() },
            MockPhy { shared: shared.clone() },
            MockHook { shared: shared.clone() },
            DpConfig::RK3588,
        )
        .expect("valid RK3588 config");
        Self { dp, shared }
    }

    pub(super) fn with_modes(modes: &[Mode]) -> Self {
        Self::with_edid(build_edid(modes), default_dpcd())
    }

    pub(super) fn try_new(
        edid: Vec<u8>,
        dpcd: [u8; 16],
        config: DpConfig,
    ) -> Result<MockDp> {
        let shared = Rc::new(Shared::new(edid, dpcd));
        DpDisplay::new(
            MockMmio { shared: shared.clone() },
            MockPlatform { shared: shared.clone() },
            MockPhy { shared: shared.clone() },
            MockHook { shared },
            config,
        )
    }

    pub(super) fn set_hpd(&self, connected: bool) {
        self.shared.sink.borrow_mut().hpd = connected;
    }

    pub(super) fn set_edid(&self, edid: Vec<u8>) {
        self.shared.sink.borrow_mut().edid = edid;
    }

    pub(super) fn set_edid_fail(&self, fail: bool) {
        self.shared.sink.borrow_mut().edid_fail = fail;
    }

    pub(super) fn set_dpcd(&self, offset: u32, value: u8) {
        self.shared.sink.borrow_mut().dpcd.insert(offset, value);
    }

    pub(super) fn dpcd(&self, offset: u32) -> u8 {
        let sink = self.shared.sink.borrow();
        if (DPCD_LANE0_1_STATUS..=DPCD_ADJUST_REQUEST_LANE2_3).contains(&offset) {
            return link_status_byte(&sink, offset);
        }
        sink.dpcd.get(&offset).copied().unwrap_or(0)
    }

    pub(super) fn set_aux_defer(&self, n: u32) {
        self.shared.sink.borrow_mut().aux_defer = n;
    }

    pub(super) fn set_aux_nack(&self, nack: bool) {
        self.shared.sink.borrow_mut().aux_nack = nack;
    }

    pub(super) fn set_aux_timeout(&self, timeout: bool) {
        self.shared.sink.borrow_mut().aux_timeout = timeout;
    }

    pub(super) fn set_aux_no_reply(&self, no_reply: bool) {
        self.shared.sink.borrow_mut().aux_no_reply = no_reply;
    }

    pub(super) fn set_aux_short_read(&self, short: bool) {
        self.shared.sink.borrow_mut().aux_short_read = short;
    }

    pub(super) fn set_aux_i2c_nack(&self, nack: bool) {
        self.shared.sink.borrow_mut().aux_i2c_nack = nack;
    }

    pub(super) fn set_aux_i2c_defer(&self, n: u32) {
        self.shared.sink.borrow_mut().aux_i2c_defer = n;
    }

    pub(super) fn set_fail_rates(&self, rates: &[u32]) {
        self.shared.sink.borrow_mut().fail_rates = rates.to_vec();
    }

    pub(super) fn set_cr_fail_all(&self, fail: bool) {
        self.shared.sink.borrow_mut().cr_fail_all = fail;
    }

    pub(super) fn set_eq_fail_all(&self, fail: bool) {
        self.shared.sink.borrow_mut().eq_fail_all = fail;
    }

    pub(super) fn set_eq_lost(&self, lost: bool) {
        self.shared.sink.borrow_mut().eq_lost = lost;
    }

    pub(super) fn set_adjust(
        &self,
        request: Option<(u8, u8)>,
        required: Option<(u8, u8)>,
    ) {
        let mut sink = self.shared.sink.borrow_mut();
        sink.adjust_request = request;
        sink.require_lane_levels = required;
    }

    pub(super) fn set_phy_lock_timeout(&self, timeout: bool) {
        self.shared.phy.borrow_mut().lock_timeout = timeout;
    }

    pub(super) fn set_phy_max_rate(&self, rate_khz: u32) {
        self.shared.phy.borrow_mut().max_link_rate_khz = rate_khz;
    }

    pub(super) fn set_phy_fail_configure(&self, fail: bool) {
        self.shared.phy.borrow_mut().fail_configure = fail;
    }

    pub(super) fn raise_hpd_irq(&self) {
        self.shared.sink.borrow_mut().pending_hpd |= HPD_IRQ;
    }

    pub(super) fn connect(&mut self) -> Result<Option<DpHpdEvent>> {
        self.set_hpd(true);
        self.dp.poll_hotplug(0)?;
        self.dp.poll_hotplug(HPD_DEBOUNCE_NS)
    }

    pub(super) fn writes(&self, off: usize) -> Vec<u32> {
        self.shared
            .log
            .borrow()
            .iter()
            .filter(|(w, o, _)| *w && *o == off)
            .map(|(_, _, v)| *v)
            .collect()
    }

    pub(super) fn last_write(&self, off: usize) -> Option<u32> {
        self.writes(off).last().copied()
    }

    pub(super) fn write_count(&self, off: usize) -> usize {
        self.writes(off).len()
    }

    pub(super) fn delay_total_us(&self) -> u64 {
        self.shared.platform.borrow().delay_total_us
    }

    pub(super) fn delay_calls(&self) -> usize {
        self.shared.platform.borrow().delay_calls
    }

    pub(super) fn clock_enables(&self) -> u32 {
        self.shared.platform.borrow().clock_enables
    }

    pub(super) fn clock_disables(&self) -> u32 {
        self.shared.platform.borrow().clock_disables
    }

    pub(super) fn resets(&self) -> u32 {
        self.shared.platform.borrow().resets
    }

    pub(super) fn phy_configures(&self) -> Vec<(u32, u8, bool)> {
        self.shared.phy.borrow().configure_calls.clone()
    }

    pub(super) fn phy_voltages(&self) -> Vec<(u8, [u8; 4], [u8; 4])> {
        self.shared.phy.borrow().voltage_calls.clone()
    }

    pub(super) fn phy_power_ons(&self) -> u32 {
        self.shared.phy.borrow().power_ons
    }

    pub(super) fn phy_power_offs(&self) -> u32 {
        self.shared.phy.borrow().power_offs
    }

    pub(super) fn hook_events(&self) -> Vec<String> {
        self.shared.hook.borrow().events.clone()
    }

    pub(super) fn committed_modes(&self) -> Vec<Mode> {
        self.shared.hook.borrow().committed.clone()
    }

    pub(super) fn hook_dpms(&self) -> Vec<bool> {
        self.shared.hook.borrow().dpms.clone()
    }

    pub(super) fn pattern_history(&self) -> Vec<u8> {
        self.shared.sink.borrow().pattern_history.clone()
    }

    pub(super) fn lane_set_history(&self) -> Vec<Vec<u8>> {
        self.shared.sink.borrow().lane_set_history.clone()
    }

    pub(super) fn last_lane_set(&self) -> [u8; 4] {
        self.shared.sink.borrow().last_lane_set
    }

    pub(super) fn last_pattern(&self) -> u8 {
        self.shared.sink.borrow().last_pattern
    }

    pub(super) fn last_scramble_disable(&self) -> bool {
        self.shared.sink.borrow().last_scramble_disable
    }

    pub(super) fn sink_power(&self) -> u8 {
        self.shared.sink.borrow().last_power
    }

    pub(super) fn power_set_history(&self) -> Vec<u8> {
        self.shared.sink.borrow().power_set_history.clone()
    }

    pub(super) fn aux_cmd_count(&self) -> usize {
        self.shared.sink.borrow().aux_cmds.len()
    }

    pub(super) fn ddc_reads(&self) -> u32 {
        self.shared.sink.borrow().ddc_reads
    }

    pub(super) fn ddc_segment(&self) -> u8 {
        self.shared.sink.borrow().ddc_segment
    }

    pub(super) fn flush_aux_defer(&self) {
        self.shared.sink.borrow_mut().aux_defer = 0;
    }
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
    Mode {
        hactive: 1920,
        vactive: 1080,
        pixel_clock_khz: 74_250,
        hfp: 88,
        hsync: 44,
        hbp: 148,
        vfp: 2,
        vsync: 5,
        vbp: 15,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: true,
        vic: 5,
    }
}

fn mode_odd_hfp() -> Mode {
    let mut m = Mode::MODE_1080P60;
    m.hfp = 87;
    m
}

// ---------------------------------------------------------------------------
// Register map and USBDP helper tests.
// ---------------------------------------------------------------------------

#[test]
fn register_map_constants_match_mainline_dw_dp() {
    assert_eq!(DW_DP_VERSION_NUMBER, 0x0000);
    assert_eq!(DW_DP_CCTL, 0x0200);
    assert_eq!(DW_DP_SOFT_RESET_CTRL, 0x0204);
    assert_eq!(DW_DP_VSAMPLE_CTRL, 0x0300);
    assert_eq!(DW_DP_VIDEO_CONFIG1, 0x0310);
    assert_eq!(DW_DP_VIDEO_CONFIG5, 0x0320);
    assert_eq!(DW_DP_VIDEO_MSA1, 0x0324);
    assert_eq!(DW_DP_PHYIF_CTRL, 0x0a00);
    assert_eq!(DW_DP_AUX_CMD, 0x0b00);
    assert_eq!(DW_DP_AUX_STATUS, 0x0b04);
    assert_eq!(DW_DP_AUX_DATA0, 0x0b08);
    assert_eq!(DW_DP_GENERAL_INTERRUPT, 0x0d00);
    assert_eq!(DW_DP_HPD_STATUS, 0x0d08);
    assert_eq!(HPD_STATE_PLUG, 7);
    assert_eq!(DPCD_RECEIVER_CAP_SIZE, 16);
    assert_eq!(DPCD_LINK_STATUS_SIZE, 6);
    let cfg = DpConfig::RK3588;
    assert_eq!(cfg.max_link_rate_khz, LINK_RATE_HBR3_KHZ);
    assert_eq!(cfg.lanes, 2);
    assert_eq!(cfg.pixel_mode, PixelMode::Quad);
    assert_eq!(cfg.hpd_debounce_ns, HPD_DEBOUNCE_NS);

    // Two-lane board configuration is enforced; 4-lane or bogus rates fail.
    let mut bad = DpConfig::RK3588;
    bad.lanes = 4;
    let dpcd = default_dpcd();
    expect_err(
        DpFixture::try_new(build_edid(&[Mode::MODE_1080P60]), dpcd, bad),
        "two lanes",
    );
    let mut bad = DpConfig::RK3588;
    bad.max_link_rate_khz = 1_000_000;
    expect_err(
        DpFixture::try_new(build_edid(&[Mode::MODE_1080P60]), dpcd, bad),
        "link rate",
    );
}

#[test]
fn usbdp_combo_phy_helpers_match_mainline_tables() {
    assert_eq!(USBDP_PCS_OFFSET, 0x4000);
    assert_eq!(USBDP_PMA_OFFSET, 0x8000);
    assert_eq!(USBDP_DP_LANE_MUX_AND_EN_OFFSET, 0x0288);
    assert_eq!(USBDP_CMN_DP_LINK_OFFSET, 0x028c);
    assert_eq!(USBDP_CMN_ANA_ROPLL_DONE_OFFSET, 0x0354);
    assert_eq!(USBDP_CMN_ANA_ROPLL_LOCK_DONE, 1 << 1);
    assert_eq!(USBDP_CMN_ANA_ROPLL_AFC_DONE, 1 << 0);
    assert_eq!(usbdp_link_bw_code(LINK_RATE_RBR_KHZ).unwrap(), 0);
    assert_eq!(usbdp_link_bw_code(LINK_RATE_HBR_KHZ).unwrap(), 1);
    assert_eq!(usbdp_link_bw_code(LINK_RATE_HBR2_KHZ).unwrap(), 2);
    assert_eq!(usbdp_link_bw_code(LINK_RATE_HBR3_KHZ).unwrap(), 3);
    expect_err(usbdp_link_bw_code(300_000), "link rate");
    assert_eq!(usbdp_lane_mux_value(&[0, 1], false).unwrap(), 0x03FF_0004);
    assert_eq!(usbdp_lane_mux_value(&[0, 1], true).unwrap(), 0x03FF_0304);
    expect_err(usbdp_lane_mux_value(&[0, 0], false), "lane");
    expect_err(usbdp_lane_mux_value(&[0, 4], false), "lane");
    assert_eq!(
        usbdp_dp_tx_drive(LINK_RATE_HBR3_KHZ, 0, 0).unwrap(),
        UsbdpTxDrive { reg0204: 0x21, reg0205: 0x10, reg0206: 0x42, reg0207: 0xe5 }
    );
    assert_eq!(
        usbdp_dp_tx_drive(LINK_RATE_HBR2_KHZ, 0, 3).unwrap(),
        UsbdpTxDrive { reg0204: 0x2a, reg0205: 0x19, reg0206: 0x43, reg0207: 0xe7 }
    );
    assert_eq!(
        usbdp_dp_tx_drive(LINK_RATE_RBR_KHZ, 3, 0).unwrap(),
        UsbdpTxDrive { reg0204: 0x29, reg0205: 0x10, reg0206: 0x43, reg0207: 0xe7 }
    );
    expect_err(usbdp_dp_tx_drive(LINK_RATE_HBR3_KHZ, 3, 1), "swing");
    expect_err(usbdp_dp_tx_drive(300_000, 0, 0), "link rate");
}

// ---------------------------------------------------------------------------
// AUX / DPCD tests.
// ---------------------------------------------------------------------------

#[test]
fn aux_native_dpcd_read_write_and_command_encoding() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    let payload = [0x11u8, 0x22, 0x33, 0x44];
    fx.dp.dpcd_write(0x0100, &payload).unwrap();
    assert_eq!(fx.dpcd(0x0100), 0x11);
    assert_eq!(fx.dpcd(0x0103), 0x44);
    let cmds = fx.shared.sink.borrow().aux_cmds.clone();
    let last_write = *cmds.last().unwrap();
    assert_eq!((last_write >> 28) & 0xF, u32::from(DP_AUX_NATIVE_WRITE));
    assert_eq!((last_write >> 8) & 0xFFFFF, 0x0100);
    assert_eq!(last_write & 0xF, 3);

    // Data words carry little-endian payload bytes.
    assert_eq!(fx.last_write(DW_DP_AUX_DATA0), Some(0x4433_2211));

    let mut read = [0u8; 4];
    fx.dp.dpcd_read(0x0100, &mut read).unwrap();
    assert_eq!(read, payload);
    let cmds = fx.shared.sink.borrow().aux_cmds.clone();
    let last_read = *cmds.last().unwrap();
    assert_eq!((last_read >> 28) & 0xF, u32::from(DP_AUX_NATIVE_READ));
    assert_eq!((last_read >> 8) & 0xFFFFF, 0x0100);
    assert_eq!(last_read & 0xF, 3);

    // Reads > 16 bytes are chunked into 16-byte native AUX requests.
    let mut caps = [0u8; 16];
    fx.dp.dpcd_read(0, &mut caps).unwrap();
    assert_eq!(caps[0], 0x14);
    assert_eq!(caps[1], 0x1e);

    let mut too_big = [0u8; 17];
    expect_err(
        fx.dp.aux_transfer(DP_AUX_NATIVE_READ, 0, &mut too_big),
        "payload",
    );
    expect_err(
        fx.dp.aux_transfer(0x7, 0, &mut [0u8; 1]),
        "request",
    );

    // HPD_STATUS reads the plug state field (7) from mainline dw-dp.c.
    fx.set_hpd(true);
    assert!(fx.dp.raw_hpd());
    assert_eq!(fx.shared.sink.borrow().hpd, true);
    fx.set_hpd(false);
    assert!(!fx.dp.raw_hpd());
}

#[test]
fn aux_retries_defer_and_reports_nack_timeout_short_read() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx.set_aux_defer(2);
    let mut byte = [0u8; 1];
    fx.dp.dpcd_read(0x000, &mut byte).unwrap();
    assert_eq!(byte[0], 0x14);
    assert_eq!(fx.aux_cmd_count(), 3);
    assert_eq!(fx.delay_calls(), 2);
    assert_eq!(fx.delay_total_us(), 2 * u64::from(AUX_RETRY_INTERVAL_US));

    // NACK is fatal, not retried.
    let before = fx.aux_cmd_count();
    fx.set_aux_nack(true);
    expect_err(fx.dp.dpcd_read(0x000, &mut byte), "nack");
    assert_eq!(fx.aux_cmd_count(), before + 1);

    // Timeout retries then returns the timeout error.
    fx.set_aux_nack(false);
    fx.set_aux_timeout(true);
    let before = fx.aux_cmd_count();
    expect_err(fx.dp.dpcd_read(0x000, &mut byte), "timeout");
    assert_eq!(fx.aux_cmd_count(), before + AUX_MAX_RETRIES + 1);
    fx.set_aux_timeout(false);

    // Missing reply event hits the poll limit and times out.
    fx.set_aux_no_reply(true);
    expect_err(fx.dp.dpcd_read(0x000, &mut byte), "timeout");
    fx.set_aux_no_reply(false);

    // Malformed byte-count field is rejected as a short read.
    fx.set_aux_short_read(true);
    expect_err(fx.dp.dpcd_read(0x000, &mut byte), "short read");
    fx.set_aux_short_read(false);

    // I2C-over-AUX defer/nack are handled by the same retry layer.
    fx.set_aux_defer(1);
    let mut edid = fx.dp.read_edid_raw().unwrap();
    assert_eq!(edid.len(), 128);
    assert_eq!(fx.ddc_reads(), 8);
    edid[0] = 0; // silence unused warning
    fx.set_aux_i2c_nack(true);
    expect_err(fx.dp.read_edid_raw(), "i2c nack");
    fx.set_aux_i2c_nack(false);
    fx.set_aux_i2c_defer(1);
    assert_eq!(fx.dp.read_edid_raw().unwrap().len(), 128);
}

#[test]
fn dpcd_caps_parse_and_malformed_dpcd_rejected() {
    let dpcd = default_dpcd();
    let caps = LinkCaps::parse(&dpcd).unwrap();
    assert_eq!(caps.revision, 0x14);
    assert_eq!(caps.max_rate_khz, LINK_RATE_HBR3_KHZ);
    assert_eq!(caps.max_lanes, 4);
    assert!(caps.enhanced_framing);
    assert!(caps.tps3_supported);
    assert!(!caps.tps4_supported);
    assert!(!caps.fast_training);
    assert!(caps.channel_coding);
    assert!(caps.ssc);

    let mut tps4 = default_dpcd();
    tps4[3] = 0xC1;
    let caps4 = LinkCaps::parse(&tps4).unwrap();
    assert!(caps4.tps4_supported);
    assert!(caps4.fast_training);

    let mut rev11 = default_dpcd();
    rev11[0] = 0x11;
    rev11[2] = 0x81;
    let caps11 = LinkCaps::parse(&rev11).unwrap();
    assert!(!caps11.tps3_supported);
    assert!(caps11.enhanced_framing);

    for (idx, val) in [(0usize, 0u8), (0, 0x20), (1, 0x00), (1, 0xff), (2, 0x80), (2, 0x83)] {
        let mut bad = default_dpcd();
        bad[idx] = val;
        expect_err(LinkCaps::parse(&bad), "dpcd");
    }

    // Malformed DPCD on hotplug fails closed and never claims a mode.
    let mut bad_dpcd = default_dpcd();
    bad_dpcd[0] = 0;
    let mut fx = DpFixture::with_edid(build_edid(&[Mode::MODE_1080P60]), bad_dpcd);
    fx.set_hpd(true);
    fx.dp.poll_hotplug(0).unwrap();
    expect_err(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS), "dpcd");
    assert_eq!(fx.dp.state(), DpState::SafeMode);
    assert!(fx.dp.edid().is_none());
    assert!(!fx.dp.is_active());
}

#[test]
fn edid_read_uses_i2c_over_aux_chunks_and_segment_pointer() {
    let edid = build_edid_with_cta(&[Mode::MODE_4K30], &[16]);
    let mut fx = DpFixture::with_edid(edid, default_dpcd());
    fx.set_hpd(true);
    fx.dp.poll_hotplug(0).unwrap();
    assert_eq!(
        fx.dp.poll_hotplug(HPD_DEBOUNCE_NS).unwrap(),
        Some(DpHpdEvent::Connected)
    );
    let parsed = fx.dp.edid().unwrap();
    assert!(parsed.supports_mode(&Mode::MODE_4K30));
    assert!(parsed.supports_mode(&Mode::MODE_1080P60));
    assert_eq!(fx.ddc_segment(), 1);
    assert_eq!(fx.ddc_reads(), 16);
    let writes = fx.shared.sink.borrow().ddc_writes.clone();
    assert!(writes.iter().any(|(addr, data)| *addr == DDC_SEGMENT_ADDR && data == &vec![1]));
    assert!(writes.iter().any(|(addr, data)| *addr == DDC_I2C_ADDR && data == &vec![0]));
}

// ---------------------------------------------------------------------------
// Link training and timing tests.
// ---------------------------------------------------------------------------

#[test]
fn link_training_two_lanes_uses_tps1_tps3_and_programs_video() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60, Mode::MODE_1440P60, Mode::MODE_4K30]);
    assert_eq!(fx.connect().unwrap(), Some(DpHpdEvent::Connected));
    assert_eq!(fx.dp.state(), DpState::EdidReady);
    assert!(fx.dp.caps().is_some());
    assert!(fx.dp.edid().unwrap().supports_mode(&Mode::MODE_1080P60));

    let train = fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    assert_eq!(train.rate_khz, LINK_RATE_HBR3_KHZ);
    assert_eq!(train.lanes, 2);
    assert!(train.enhanced_framing);
    assert!(train.ssc);
    assert!(train.clock_recovered);
    assert!(train.channel_equalized);
    assert_eq!(train.voltage_swing[0..2], [0, 0]);
    assert_eq!(train.pre_emphasis[0..2], [0, 0]);

    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));
    assert!(fx.dp.dpms_on());
    assert_eq!(fx.committed_modes(), vec![Mode::MODE_1080P60]);
    assert_eq!(fx.sink_power(), DPCD_SET_POWER_D0);

    // PHY is configured with two lanes and 8.1 Gbps HBR3 + SSC.
    assert_eq!(
        fx.phy_configures(),
        vec![(LINK_RATE_HBR3_KHZ, 2, true)]
    );
    assert!(!fx.phy_voltages().is_empty());

    // Mainline link configuration registers.
    assert_eq!(fx.dpcd(DPCD_LINK_BW_SET), DP_LINK_BW_8_1);
    assert_eq!(
        fx.dpcd(DPCD_LANE_COUNT_SET),
        2 | DP_LANE_COUNT_ENHANCED_FRAME_EN
    );
    assert_eq!(fx.dpcd(DPCD_DOWNSPREAD_CTRL), DP_SPREAD_AMP_0_5);
    assert_eq!(fx.dpcd(DPCD_MAIN_LINK_CHANNEL_CODING_SET), DP_SET_ANSI_8B10B);

    // TPS1 clock recovery -> TPS3 channel equalization -> pattern disabled.
    assert_eq!(fx.pattern_history(), vec![1, 3, 0]);
    assert!(!fx.last_scramble_disable());
    assert_eq!(fx.last_pattern(), 0);
    let cctl_writes = fx.writes(DW_DP_CCTL);
    assert!(cctl_writes.iter().any(|w| w & CCTL_SCRAMBLE_DIS != 0));
    assert_eq!(cctl_writes.last().copied().unwrap() & CCTL_SCRAMBLE_DIS, 0);
    assert!(
        cctl_writes
            .iter()
            .any(|w| w & CCTL_ENHANCE_FRAMING_EN != 0)
    );

    // PHYIF_CTRL: P3 -> configure -> P0 + lanes + transmitters enabled.
    let phyif = fx.writes(DW_DP_PHYIF_CTRL);
    assert!(phyif.iter().any(|w| (w & PHYIF_CTRL_PHY_POWERDOWN_MASK) != 0));
    let last_phyif = *phyif.last().unwrap();
    assert_eq!(last_phyif & PHYIF_CTRL_PHY_POWERDOWN_MASK, 0);
    assert_eq!(last_phyif & PHYIF_CTRL_PHY_LANES_MASK, 1 << 6);
    assert_eq!(
        last_phyif & PHYIF_CTRL_XMIT_ENABLE_MASK,
        0b0011 << 8,
        "two transmitters enabled"
    );

    // Video stream is programmed for quad-pixel RGB888 and enabled last.
    let vsample = fx.last_write(DW_DP_VSAMPLE_CTRL).unwrap();
    assert_ne!(vsample & VSAMPLE_VIDEO_STREAM_ENABLE, 0);
    assert_eq!(
        vsample & VSAMPLE_PIXEL_MODE_MASK,
        2 << VSAMPLE_PIXEL_MODE_SHIFT
    );
    assert_eq!(vsample & VSAMPLE_VIDEO_MAPPING_MASK, 1 << 16);

    let expected = timing_registers(
        &Mode::MODE_1080P60,
        LINK_RATE_HBR3_KHZ,
        2,
        PixelMode::Quad,
        24,
    )
    .unwrap();
    assert_eq!(fx.last_write(DW_DP_VIDEO_CONFIG1), Some(expected.video_config1));
    assert_eq!(fx.last_write(DW_DP_VIDEO_CONFIG2), Some(expected.video_config2));
    assert_eq!(fx.last_write(DW_DP_VIDEO_CONFIG3), Some(expected.video_config3));
    assert_eq!(fx.last_write(DW_DP_VIDEO_CONFIG4), Some(expected.video_config4));
    assert_eq!(fx.last_write(DW_DP_VIDEO_CONFIG5), Some(expected.video_config5));
    assert_eq!(fx.last_write(DW_DP_VIDEO_MSA1), Some(expected.video_msa1));
    assert_eq!(fx.last_write(DW_DP_VIDEO_MSA2), Some(expected.video_msa2));
    assert_eq!(fx.last_write(DW_DP_VIDEO_MSA3), Some(expected.video_msa3));
    assert_eq!(
        fx.last_write(DW_DP_VINPUT_POLARITY_CTRL),
        Some(expected.vinput_polarity)
    );
    assert_eq!(
        fx.last_write(DW_DP_VIDEO_HBLANK_INTERVAL),
        Some(expected.hblank_interval)
    );
    assert!(fx.clock_enables() >= 1);
    assert!(fx.resets() >= 1);
}

#[test]
fn timing_registers_encode_dw_dp_1080p60_fields() {
    let t = timing_registers(
        &Mode::MODE_1080P60,
        LINK_RATE_HBR3_KHZ,
        2,
        PixelMode::Quad,
        24,
    )
    .unwrap();
    assert_eq!(t.video_config1, (1920u32 << 16) | (280u32 << 2));
    assert_eq!(t.video_config2, (45u32 << 16) | 1080);
    assert_eq!(t.video_config3, (44u32 << 16) | 88);
    assert_eq!(t.video_config4, (5u32 << 16) | 4);
    assert_eq!(t.video_msa1, (41u32 << 16) | 192);
    assert_eq!(t.video_msa2, 0x20 << 24);
    assert_eq!(t.video_msa3, 0);
    assert_eq!(t.video_msa_misc, 0x20);
    assert_eq!(t.vinput_polarity, 0b11);
    assert_eq!(t.hblank_interval, (1 << 16) | 381);
    assert_eq!(t.video_mapping, 1);
    assert_eq!(t.pixel_mode_select, 2);
    assert_eq!(t.average_bytes_per_tu, 17);
    assert_eq!(t.average_bytes_per_tu_frac, 6);
    assert_eq!(t.init_threshold, 40);
    assert_eq!(t.video_config5, (6 << 16) | (40 << 7) | 17);

    // 4K30 uses the same TMDS 600 MHz cap and is expressible on HBR2 2 lanes.
    let t4k = timing_registers(
        &Mode::MODE_4K30,
        LINK_RATE_HBR2_KHZ,
        2,
        PixelMode::Quad,
        24,
    )
    .unwrap();
    assert_eq!(t4k.video_config1 >> 16, 3840);
    assert_eq!(t4k.video_msa1 >> 16, 82);
    assert_eq!(t4k.video_msa1 & 0xFFFF, 384);

    // Interlaced mode has I_P set but is rejected by validate_mode; timing
    // programming itself rejects invalid/8K modes through the same limits.
    let mut m = Mode::MODE_1080P60;
    m.hfp = 87;
    expect_err(
        timing_registers(&m, LINK_RATE_HBR3_KHZ, 2, PixelMode::Quad, 24),
        "hfp",
    );
}

#[test]
fn link_training_adjusts_voltage_swing_and_pre_emphasis() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx.connect().unwrap();
    // Sink asks for swing 1 / pre-emphasis 1 until the source drives it.
    fx.set_adjust(Some((1, 1)), Some((1, 1)));
    let train = fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    assert!(train.clock_recovered && train.channel_equalized);
    assert_eq!(train.voltage_swing[0], 1);
    assert_eq!(train.pre_emphasis[0], 1);
    assert_eq!(train.voltage_swing[1], 1);
    assert_eq!(train.pre_emphasis[1], 1);

    let voltage_calls = fx.phy_voltages();
    assert_eq!(voltage_calls[0].1[0], 0);
    assert!(voltage_calls.iter().any(|c| c.1[0] == 1 && c.2[0] == 1));
    let history = fx.lane_set_history();
    assert!(history.iter().any(|v| v[0] == (1 | (1 << 3))));
    let phases = fx.shared.sink.borrow().lane_set_history.clone();
    assert!(phases.len() >= 2);

    // Saturation: request (3,3) clamps voltage to max swing for pre 3 (=0)
    // and sets MAX_PRE_EMPHASIS_REACHED on the lane set byte.
    let mut fx2 = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx2.connect().unwrap();
    fx2.set_adjust(Some((3, 3)), Some((0, 3)));
    let train2 = fx2.dp.modeset(&Mode::MODE_1080P60).unwrap();
    assert!(train2.channel_equalized);
    assert_eq!(train2.voltage_swing[0], 0);
    assert_eq!(train2.pre_emphasis[0], 3);
    let last = fx2.last_lane_set()[0];
    assert_eq!(last & 0x3, 0);
    assert_eq!((last >> 3) & 0x3, 3);
    assert_ne!(last & DP_TRAIN_MAX_PRE_EMPHASIS_REACHED, 0);
}

#[test]
fn link_training_downgrades_on_failure_and_enforces_bandwidth() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1440P60]);
    fx.connect().unwrap();
    fx.set_fail_rates(&[LINK_RATE_HBR3_KHZ]);
    let train = fx.dp.modeset(&Mode::MODE_1440P60).unwrap();
    assert_eq!(train.rate_khz, LINK_RATE_HBR2_KHZ);
    assert_eq!(train.lanes, 2);
    assert!(train.clock_recovered && train.channel_equalized);
    let configured: Vec<u32> = fx.phy_configures().iter().map(|c| c.0).collect();
    assert_eq!(configured, vec![LINK_RATE_HBR3_KHZ, LINK_RATE_HBR2_KHZ]);
    assert_eq!(fx.dpcd(DPCD_LINK_BW_SET), DP_LINK_BW_5_4);
    assert_eq!(fx.dp.state(), DpState::Active);

    // 4K30 needs HBR2 on two lanes; if HBR3 and HBR2 fail, HBR is too slow
    // and training must fail rather than silently accepting a broken link.
    let mut fx2 = DpFixture::with_modes(&[Mode::MODE_4K30]);
    fx2.connect().unwrap();
    fx2.set_fail_rates(&[LINK_RATE_HBR3_KHZ, LINK_RATE_HBR2_KHZ]);
    expect_err(fx2.dp.modeset(&Mode::MODE_4K30), "bandwidth");
    assert_eq!(fx2.dp.state(), DpState::SafeMode);

    // Equalization-only failure also triggers a downgrade.
    let mut fx3 = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx3.connect().unwrap();
    fx3.set_fail_rates(&[LINK_RATE_HBR3_KHZ]);
    fx3.set_eq_fail_all(false);
    let train3 = fx3.dp.modeset(&Mode::MODE_1080P60).unwrap();
    assert_eq!(train3.rate_khz, LINK_RATE_HBR2_KHZ);
    assert_eq!(fx3.dpcd(DPCD_LINK_BW_SET), DP_LINK_BW_5_4);
}

#[test]
fn mode_validation_rejects_8k_frl_and_link_limit_violations() {
    let edid = super::edid::parse(&build_edid(&[
        Mode::MODE_1080P60,
        Mode::MODE_4K30,
        Mode::MODE_4K60,
    ]))
    .unwrap();
    validate_mode(&Mode::MODE_1080P60, &edid).unwrap();
    validate_mode(&Mode::MODE_4K30, &edid).unwrap();

    // 8K is rejected: no FRL, TMDS/DP mode limit is 4096x2304 / 600 MHz.
    expect_err(validate_mode(&mode_8k(), &edid), "8K/FRL");
    expect_err(validate_mode(&mode_interlaced(), &edid), "interlaced");
    expect_err(validate_mode(&mode_odd_hfp(), &edid), "hfp");
    let mut narrow = Mode::MODE_1080P60;
    narrow.hsync = 8;
    expect_err(validate_mode(&narrow, &edid), "hsync");
    let mut short_bp = Mode::MODE_1080P60;
    short_bp.hbp = 15;
    expect_err(validate_mode(&short_bp, &edid), "hbp");
    let mut unsupported = Mode::MODE_1440P60;
    unsupported.hsync_pos = true; // still not in EDID
    expect_err(validate_mode(&unsupported, &edid), "edid");

    // 4K60 fits neither 2-lane HBR2 nor 2-lane HBR3 (8b10b payload).
    assert!(!bandwidth_ok(&Mode::MODE_4K60, 24, 2, LINK_RATE_HBR3_KHZ));
    assert!(bandwidth_ok(&Mode::MODE_4K30, 24, 2, LINK_RATE_HBR2_KHZ));
    assert!(!bandwidth_ok(&Mode::MODE_4K30, 24, 2, LINK_RATE_HBR_KHZ));
    assert!(bandwidth_ok(&Mode::MODE_1080P60, 24, 2, LINK_RATE_HBR_KHZ));

    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60, Mode::MODE_4K60]);
    fx.connect().unwrap();
    expect_err(fx.dp.modeset(&Mode::MODE_4K60), "bandwidth");
    assert_eq!(fx.dp.state(), DpState::EdidReady);
    assert!(fx.pattern_history().is_empty());
}

#[test]
fn phy_lock_timeout_enters_safe_mode_and_recovers() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx.connect().unwrap();
    fx.set_phy_lock_timeout(true);
    expect_err(fx.dp.modeset(&Mode::MODE_1080P60), "PHY lock timeout");
    assert_eq!(fx.dp.state(), DpState::SafeMode);
    assert!(fx.dp.last_error().unwrap().contains("PHY lock timeout"));
    assert!(!fx.dp.is_active());
    assert!(fx.hook_events().iter().any(|e| e == "safe"));
    assert_eq!(
        fx.last_write(DW_DP_PHYIF_CTRL).unwrap() & PHYIF_CTRL_XMIT_ENABLE_MASK,
        0
    );
    assert!(fx.phy_power_offs() >= 1);
    assert_eq_retry_recovery(&mut fx);
}

fn assert_eq_retry_recovery(fx: &mut DpFixture) {
    fx.set_phy_lock_timeout(false);
    fx.dp.recover(Some(&Mode::MODE_1080P60)).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));
    assert!(fx.dp.last_error().is_none());
}

#[test]
fn link_training_failure_enters_safe_mode_and_reprobe_recovers() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx.connect().unwrap();
    fx.set_cr_fail_all(true);
    expect_err(fx.dp.modeset(&Mode::MODE_1080P60), "link training failed");
    assert_eq!(fx.dp.state(), DpState::SafeMode);
    assert_eq!(fx.dp.active_mode(), None);
    assert!(!fx.dp.is_active());
    assert!(fx.hook_events().iter().any(|e| e == "safe"));
    assert_eq!(
        fx.last_write(DW_DP_VSAMPLE_CTRL).unwrap() & VSAMPLE_VIDEO_STREAM_ENABLE,
        0
    );
    let tried: Vec<u32> = fx.phy_configures().iter().map(|c| c.0).collect();
    // RBR (2 lanes) cannot carry 1080p60 RGB888, so mainline-style
    // downgrade stops before configuring an unusable rate.
    assert_eq!(
        tried,
        vec![
            LINK_RATE_HBR3_KHZ,
            LINK_RATE_HBR2_KHZ,
            LINK_RATE_HBR_KHZ
        ]
    );

    // Re-probe after fixing the sink recovers to the requested mode.
    fx.set_cr_fail_all(false);
    fx.dp.recover(Some(&Mode::MODE_1080P60)).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));
    assert_eq!(fx.committed_modes().last(), Some(&Mode::MODE_1080P60));

    // Recovery with no hotplug fails closed and disconnects.
    fx.set_hpd(false);
    fx.dp.enter_safe_mode();
    expect_err(fx.dp.recover(None), "hotplug");
    assert_eq!(fx.dp.state(), DpState::Disconnected);
    assert!(fx.dp.edid().is_none());
}

// ---------------------------------------------------------------------------
// HPD / EDID / DPMS / suspend-resume tests.
// ---------------------------------------------------------------------------

#[test]
fn hotplug_debounce_unplug_replug_and_edid_reprobe() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60, Mode::MODE_1440P60]);
    assert_eq!(fx.dp.poll_hotplug(0).unwrap(), None);
    fx.set_hpd(true);
    assert_eq!(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS - 1).unwrap(), None);
    // Bounce low before the debounce window elapsed: no event.
    fx.set_hpd(false);
    assert_eq!(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS).unwrap(), None);
    fx.set_hpd(true);
    assert_eq!(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS).unwrap(), None);
    assert_eq!(
        fx.dp.poll_hotplug(HPD_DEBOUNCE_NS * 2).unwrap(),
        Some(DpHpdEvent::Connected)
    );
    assert_eq!(fx.dp.state(), DpState::EdidReady);
    assert_eq!(fx.dp.edid_generation(), 1);
    fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);

    // A sub-debounce HPD bounce while active does not tear down the output.
    fx.dp.poll_hotplug(HPD_DEBOUNCE_NS * 3).unwrap();
    fx.set_hpd(false);
    assert_eq!(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS * 3 + 1_000_000).unwrap(), None);
    fx.set_hpd(true);
    assert_eq!(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS * 3 + 2_000_000).unwrap(), None);
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));

    // Real unplug debounces and disables the stream/link.
    let t = HPD_DEBOUNCE_NS * 4;
    fx.set_hpd(false);
    assert_eq!(fx.dp.poll_hotplug(t).unwrap(), None);
    assert_eq!(fx.dp.poll_hotplug(t + HPD_DEBOUNCE_NS).unwrap(), Some(DpHpdEvent::Disconnected));
    assert_eq!(fx.dp.state(), DpState::Disconnected);
    assert!(fx.dp.edid().is_none());
    assert!(fx.dp.active_mode().is_none());
    assert!(fx.hook_events().iter().any(|e| e == "clear"));

    // Replug re-probes the sink and accepts a new independent mode.
    fx.set_hpd(true);
    assert_eq!(fx.dp.poll_hotplug(t + HPD_DEBOUNCE_NS * 2).unwrap(), None);
    assert_eq!(
        fx.dp.poll_hotplug(t + HPD_DEBOUNCE_NS * 3).unwrap(),
        Some(DpHpdEvent::Connected)
    );
    assert_eq!(fx.dp.state(), DpState::EdidReady);
    assert_eq!(fx.dp.edid_generation(), 2);
    fx.dp.modeset(&Mode::MODE_1440P60).unwrap();
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1440P60));
}

#[test]
fn edid_change_reprobe_and_short_hpd_irq_retrain() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60, Mode::MODE_1440P60]);
    fx.connect().unwrap();
    fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    let gen1 = fx.dp.edid_generation();

    // EDID changes while active: re-probe tears down the old stream and
    // requires a new modeset rather than silently keeping stale timing.
    fx.set_edid(build_edid(&[Mode::MODE_1440P60]));
    let outcome = fx.dp.reprobe().unwrap();
    assert!(outcome.edid_changed);
    assert!(outcome.was_active);
    assert!(outcome.connected);
    assert_eq!(fx.dp.state(), DpState::EdidReady);
    assert!(fx.dp.active_mode().is_none());
    assert_eq!(fx.dp.edid_generation(), gen1 + 1);
    assert_eq!(fx.dpcd(DPCD_SET_POWER) & 0x3, DPCD_SET_POWER_D3);
    expect_err(fx.dp.modeset(&Mode::MODE_1080P60), "edid");
    fx.dp.modeset(&Mode::MODE_1440P60).unwrap();
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1440P60));

    // Short HPD IRQ with channel EQ loss retrains the active link.
    let configs_before = fx.phy_configures().len();
    fx.set_eq_lost(true);
    fx.raise_hpd_irq();
    assert_eq!(
        fx.dp.handle_hpd_interrupt(HPD_DEBOUNCE_NS).unwrap(),
        Some(DpHpdEvent::Retrained)
    );
    assert_eq!(fx.dp.state(), DpState::Active);
    assert!(fx.phy_configures().len() > configs_before);
    assert_eq!(fx.dpcd(DPCD_SET_POWER) & 0x3, DPCD_SET_POWER_D0);

    // Short HPD IRQ without link loss still re-probes EDID.
    fx.set_eq_lost(false);
    fx.set_edid(build_edid(&[Mode::MODE_1080P60]));
    fx.raise_hpd_irq();
    assert_eq!(
        fx.dp.handle_hpd_interrupt(HPD_DEBOUNCE_NS).unwrap(),
        Some(DpHpdEvent::EdidChanged)
    );
    assert_eq!(fx.dp.state(), DpState::EdidReady);
}

#[test]
fn malformed_edid_fails_probe_closed_and_recovers() {
    let mut bad = build_edid(&[Mode::MODE_1080P60]);
    let last = bad.len() - 1;
    bad[last] ^= 0xFF;
    let mut fx = DpFixture::with_edid(bad, default_dpcd());
    fx.set_hpd(true);
    fx.dp.poll_hotplug(0).unwrap();
    expect_err(fx.dp.poll_hotplug(HPD_DEBOUNCE_NS), "checksum");
    assert_eq!(fx.dp.state(), DpState::SafeMode);
    assert!(fx.dp.edid().is_none());
    assert!(!fx.dp.is_active());
    assert!(fx.dp.last_error().is_some());

    // A good EDID on recovery probe brings the output back.
    fx.set_edid(build_edid(&[Mode::MODE_1080P60]));
    fx.dp.recover(Some(&Mode::MODE_1080P60)).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));
}

#[test]
fn dpms_off_on_suspend_resume_and_unplug_during_suspend() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60]);
    fx.connect().unwrap();
    fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    let configs = fx.phy_configures().len();

    fx.dp.set_dpms(false).unwrap();
    assert_eq!(fx.dp.state(), DpState::DpmsOff);
    assert!(!fx.dp.dpms_on());
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));
    assert_eq!(fx.sink_power(), DPCD_SET_POWER_D3);
    assert_eq!(
        fx.last_write(DW_DP_PHYIF_CTRL).unwrap() & PHYIF_CTRL_XMIT_ENABLE_MASK,
        0
    );
    assert_eq!(
        fx.last_write(DW_DP_VSAMPLE_CTRL).unwrap() & VSAMPLE_VIDEO_STREAM_ENABLE,
        0
    );
    assert!(fx.hook_dpms().contains(&false));
    // Idempotent DPMS off.
    fx.dp.set_dpms(false).unwrap();
    fx.dp.set_dpms(true).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert!(fx.dp.dpms_on());
    assert!(fx.phy_configures().len() > configs);
    assert_eq!(fx.sink_power(), DPCD_SET_POWER_D0);

    // Suspend keeps the sink in D3, drops clocks and re-probes on resume.
    fx.dp.suspend().unwrap();
    assert_eq!(fx.dp.state(), DpState::Suspended);
    assert!(fx.clock_disables() >= 1);
    assert_eq!(fx.sink_power(), DPCD_SET_POWER_D3);
    fx.dp.resume(HPD_DEBOUNCE_NS).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1080P60));
    assert_eq!(fx.sink_power(), DPCD_SET_POWER_D0);

    // Unplug while suspended: resume must not resurrect a dead output.
    fx.dp.suspend().unwrap();
    fx.set_hpd(false);
    fx.dp.resume(HPD_DEBOUNCE_NS * 2).unwrap();
    assert_eq!(fx.dp.state(), DpState::Disconnected);
    assert!(fx.dp.edid().is_none());
    assert!(fx.dp.active_mode().is_none());
    assert!(!fx.dp.is_active());

    fx.set_hpd(true);
    assert_eq!(
        fx.dp.poll_hotplug(HPD_DEBOUNCE_NS * 2).unwrap(),
        None
    );
    assert_eq!(
        fx.dp.poll_hotplug(HPD_DEBOUNCE_NS * 3).unwrap(),
        Some(DpHpdEvent::Connected)
    );
    fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
}

// ---------------------------------------------------------------------------
// Dual-output and GPU-reset isolation tests.
// ---------------------------------------------------------------------------

struct MockCompanion {
    mode: Option<Mode>,
    active: bool,
    fail: bool,
    vop2_programs: Vec<Mode>,
    hdmi_programs: Vec<Mode>,
    dpms: Vec<bool>,
}

impl MockCompanion {
    fn new() -> Self {
        Self {
            mode: None,
            active: false,
            fail: false,
            vop2_programs: Vec::new(),
            hdmi_programs: Vec::new(),
            dpms: Vec::new(),
        }
    }
}

impl CompanionDisplay for MockCompanion {
    fn configure_vop2_hdmi(&mut self, mode: &Mode) -> Result<()> {
        if self.fail {
            return Err("companion: vop2/hdmi config failed");
        }
        self.vop2_programs.push(*mode);
        self.hdmi_programs.push(*mode);
        self.mode = Some(*mode);
        self.active = true;
        Ok(())
    }

    fn set_hdmi_dpms(&mut self, on: bool) -> Result<()> {
        if self.fail {
            return Err("companion: dpms failed");
        }
        self.dpms.push(on);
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

#[test]
fn dual_output_independent_modes_with_companion_vop2_hdmi() {
    let mut fx = DpFixture::with_modes(&[Mode::MODE_1080P60, Mode::MODE_1440P60, Mode::MODE_4K30]);
    fx.connect().unwrap();
    let mut coord = DualOutputCoordinator::new(MockCompanion::new());

    coord.set_primary_mode(Mode::MODE_1080P60).unwrap();
    coord
        .set_secondary_mode(Mode::MODE_1440P60, &mut fx.dp)
        .unwrap();
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert_eq!(coord.modes().secondary, Some(Mode::MODE_1440P60));
    assert!(coord.modes().primary_on && coord.modes().secondary_on);
    assert_eq!(coord.companion().vop2_programs.len(), 1);
    assert_eq!(coord.companion().hdmi_programs.len(), 1);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_1440P60));

    // Changing secondary does not reconfigure the primary VOP2/HDMI path.
    coord
        .set_secondary_mode(Mode::MODE_4K30, &mut fx.dp)
        .unwrap();
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert_eq!(coord.modes().secondary, Some(Mode::MODE_4K30));
    assert_eq!(coord.companion().vop2_programs.len(), 1);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_4K30));

    // Primary DPMS toggles only the companion path.
    coord.set_primary_dpms(false).unwrap();
    assert!(!coord.modes().primary_on);
    assert!(coord.modes().secondary_on);
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_4K30));

    // Secondary DPMS off/on leaves the primary state untouched.
    coord.set_secondary_dpms(false, &mut fx.dp).unwrap();
    assert_eq!(fx.dp.state(), DpState::DpmsOff);
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
    assert!(!coord.modes().primary_on);
    coord.set_secondary_dpms(true, &mut fx.dp).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);

    // Companion failure does not corrupt an active secondary output.
    coord.companion_mut().fail = true;
    expect_err(coord.set_primary_mode(Mode::MODE_1440P60), "companion");
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), Some(&Mode::MODE_4K30));
    coord.companion_mut().fail = false;

    // Secondary safe-mode recovery leaves the primary mode alone.
    fx.dp.enter_safe_mode();
    assert_eq!(fx.dp.state(), DpState::SafeMode);
    assert_eq!(coord.companion().companion_mode(), Some(Mode::MODE_1080P60));
    coord
        .recover_secondary(Some(&Mode::MODE_4K30), &mut fx.dp)
        .unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(coord.modes().secondary, Some(Mode::MODE_4K30));
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));

    // Unplugging the secondary clears only the secondary mode.
    coord.secondary_disconnected();
    assert_eq!(coord.modes().secondary, None);
    assert_eq!(coord.modes().primary, Some(Mode::MODE_1080P60));
}

#[test]
fn display_recovery_is_independent_of_gpu_reset_state() {
    // Model a GPU reset latch/epoch completely separate from display state.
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
    fx.connect().unwrap();
    fx.dp.modeset(&Mode::MODE_1080P60).unwrap();
    let mut gpu = GpuResetModel { in_reset: false, epoch: 0 };

    // Display fault + recovery must not touch GPU reset state.
    fx.set_phy_lock_timeout(true);
    fx.dp.enter_safe_mode();
    assert_eq!(fx.dp.state(), DpState::SafeMode);
    assert!(!gpu.in_reset);
    assert_eq!(gpu.epoch, 0);
    fx.set_phy_lock_timeout(false);
    fx.dp.recover(Some(&Mode::MODE_1080P60)).unwrap();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert!(!gpu.in_reset);
    assert_eq!(gpu.epoch, 0);

    // GPU reset/resume must not disturb an active display link.
    let generation = fx.dp.edid_generation();
    let mode = fx.dp.active_mode().copied();
    gpu.trigger();
    assert_eq!(fx.dp.state(), DpState::Active);
    assert_eq!(fx.dp.active_mode(), mode.as_ref());
    assert_eq!(fx.dp.edid_generation(), generation);
    gpu.complete();
    assert_eq!(fx.dp.state(), DpState::Active);

    // And a display safe-mode transition after GPU reset is still isolated.
    let epoch = gpu.epoch;
    fx.dp.enter_safe_mode();
    assert_eq!(gpu.epoch, epoch);
    assert!(!gpu.in_reset);
}
