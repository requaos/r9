//! Rockchip RK3588 native HDMI: DW HDMI QP transmitter + Samsung HDPTX PHY.
//!
//! RED stub: API surface only; implementation lands in the following commit.

#![forbid(unsafe_code)]

use port::Result;

use super::edid::{Edid, Mode};

pub const HOTPLUG_DEBOUNCE_NS: u64 = 150_000_000;
pub const HDMI20_MAX_TMDS_CHAR_RATE: u64 = 600_000_000;
pub const HDMI14_MAX_TMDS_CHAR_RATE: u64 = 340_000_000;

pub trait HdmiMmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: HdmiMmio + ?Sized> HdmiMmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdptxReset {
    Apb,
    Init,
    Cmn,
    Lane,
}

pub trait HdptxPlatform {
    fn reset_assert(&mut self, reset: HdptxReset) -> Result<()>;
    fn reset_deassert(&mut self, reset: HdptxReset) -> Result<()>;
    fn delay_us(&mut self, us: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoplConfig {
    pub pms_mdiv: u8,
    pub pms_mdiv_afc: u8,
    pub pms_pdiv: u8,
    pub pms_refdiv: u8,
    pub pms_sdiv: u8,
    pub sdm_en: u8,
    pub sdm_deno: u8,
    pub sdm_num_sign: u8,
    pub sdm_num: u8,
    pub sdc_n: u8,
    pub sdc_num: u8,
    pub sdc_deno: u8,
}

pub fn tmds_ropll_config(_rate_hz: u64) -> Result<RoplConfig> {
    Err("hdmi: not implemented")
}

pub struct HdptxPhy<M: HdmiMmio, G: HdmiMmio, R: HdptxPlatform> {
    _mmio: M,
    _grf: G,
    _platform: R,
}

impl<M: HdmiMmio, G: HdmiMmio, R: HdptxPlatform> HdptxPhy<M, G, R> {
    pub fn new(mmio: M, grf: G, platform: R) -> Self {
        Self { _mmio: mmio, _grf: grf, _platform: platform }
    }

    pub fn status(&self) -> u32 {
        0
    }

    pub fn clock_ready(&self) -> bool {
        false
    }

    pub fn link_locked(&self) -> bool {
        false
    }

    pub fn enable_tmds(&mut self, _tmds_char_rate_hz: u64, _bpc: u8) -> Result<()> {
        Err("hdmi: not implemented")
    }

    pub fn disable(&mut self) -> Result<()> {
        Err("hdmi: not implemented")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpdDebouncer {
    debounce_ns: u64,
    stable: bool,
    candidate: bool,
    candidate_since_ns: u64,
}

impl HpdDebouncer {
    pub const fn new(debounce_ns: u64) -> Self {
        Self { debounce_ns, stable: false, candidate: false, candidate_since_ns: 0 }
    }

    pub fn reset(&mut self, _state: bool, _now_ns: u64) {}

    pub fn update(&mut self, _raw: bool, _now_ns: u64) -> Option<bool> {
        None
    }

    pub const fn stable(&self) -> bool {
        self.stable
    }

    pub const fn candidate(&self) -> bool {
        self.candidate
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HdmiState {
    Disconnected,
    Connected,
    EdidReady,
    Active,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkValidation {
    pub tmds_char_rate_hz: u64,
    pub bpc: u8,
    pub scrambler_required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AviInfoFrame {
    pub color_space: u8,
    pub scan_info: u8,
    pub colorimetry: u8,
    pub picture_aspect: u8,
    pub active_aspect: u8,
    pub rgb_quant_range: u8,
    pub vic: u8,
    pub pixel_repeat: u8,
}

impl AviInfoFrame {
    pub const fn for_mode(mode: &Mode) -> Self {
        Self {
            color_space: 0,
            scan_info: 0,
            colorimetry: 2,
            picture_aspect: 2,
            active_aspect: 8,
            rgb_quant_range: 2,
            vic: mode.vic,
            pixel_repeat: 0,
        }
    }

    pub fn encode(&self) -> [u8; 17] {
        [0u8; 17]
    }
}

pub fn avi_checksum_valid(_pkt: &[u8; 17]) -> bool {
    false
}

pub fn compute_tmds_rate(_mode: &Mode, _bpc: u8) -> Result<u64> {
    Err("hdmi: not implemented")
}

pub fn validate_link(
    _mode: &Mode,
    _edid: &Edid,
    _hpd_stable: bool,
    _phy_locked: bool,
    _bpc: u8,
) -> Result<LinkValidation> {
    Err("hdmi: not implemented")
}

pub trait HdmiLink {
    fn configure_link(&mut self, mode: &Mode, tmds_char_rate_hz: u64, bpc: u8) -> Result<()>;
    fn disable_link(&mut self) -> Result<()> {
        Ok(())
    }
}

pub struct HdmiQp<M: HdmiMmio, S: HdmiMmio, V: HdmiMmio> {
    _mmio: M,
    _sys_grf: S,
    _vo_grf: V,
    _port_id: u8,
    _ref_clk_hz: u32,
    _debounce: HpdDebouncer,
    _state: HdmiState,
}

impl<M: HdmiMmio, S: HdmiMmio, V: HdmiMmio> HdmiQp<M, S, V> {
    pub fn new(
        mmio: M,
        sys_grf: S,
        vo_grf: V,
        port_id: u8,
        ref_clk_hz: u32,
    ) -> Result<Self> {
        let _ = (mmio, sys_grf, vo_grf, port_id, ref_clk_hz);
        Err("hdmi: not implemented")
    }

    pub fn init(&mut self) -> Result<()> {
        Err("hdmi: not implemented")
    }

    pub fn io_init(&mut self) -> Result<()> {
        Err("hdmi: not implemented")
    }

    pub fn mask_hpd(&mut self) -> Result<()> {
        Err("hdmi: not implemented")
    }

    pub fn unmask_hpd(&mut self) -> Result<()> {
        Err("hdmi: not implemented")
    }

    pub fn read_hpd(&self) -> bool {
        false
    }

    pub fn hpd_irq_pending(&self) -> bool {
        false
    }

    pub fn update_hotplug(&mut self, _raw: bool, _now_ns: u64) -> Option<bool> {
        None
    }

    pub fn stable_hpd(&self) -> bool {
        false
    }

    pub fn state(&self) -> HdmiState {
        self._state
    }

    pub fn read_edid_block(&mut self, _block: u8) -> Result<[u8; 128]> {
        Err("hdmi: not implemented")
    }

    pub fn read_edid(&mut self) -> Result<Edid> {
        Err("hdmi: not implemented")
    }

    pub fn bring_up<PM: HdmiMmio, PG: HdmiMmio, PR: HdptxPlatform, L: HdmiLink>(
        &mut self,
        _mode: &Mode,
        _edid: &Edid,
        _bpc: u8,
        _phy: &mut HdptxPhy<PM, PG, PR>,
        _link: &mut L,
    ) -> Result<LinkValidation> {
        Err("hdmi: not implemented")
    }

    pub fn disable<PM: HdmiMmio, PG: HdmiMmio, PR: HdptxPlatform, L: HdmiLink>(
        &mut self,
        _phy: &mut HdptxPhy<PM, PG, PR>,
        _link: &mut L,
    ) -> Result<()> {
        Err("hdmi: not implemented")
    }
}
