//! Portable EDID 1.4 / CTA-861 parser for the Orange Pi 5 Pro native HDMI path.
//!
//! RED stub: API surface only; implementation lands in the following commit.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use port::Result;

pub const EDID_BLOCK_LEN: usize = 128;
pub const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
pub const CTA_EXTENSION_TAG: u8 = 0x02;
pub const HDMI_IEEE_OUI: [u8; 3] = [0x03, 0x0C, 0x00];
pub const HDMI_FORUM_OUI: [u8; 3] = [0xD8, 0x5D, 0xC4];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mode {
    pub pixel_clock_khz: u32,
    pub hactive: u16,
    pub hfp: u16,
    pub hsync: u16,
    pub hbp: u16,
    pub vactive: u16,
    pub vfp: u16,
    pub vsync: u16,
    pub vbp: u16,
    pub hsync_pos: bool,
    pub vsync_pos: bool,
    pub interlaced: bool,
    pub vic: u8,
}

impl Mode {
    pub const MODE_1080P60: Self = Self {
        pixel_clock_khz: 148_500,
        hactive: 1920,
        hfp: 88,
        hsync: 44,
        hbp: 148,
        vactive: 1080,
        vfp: 4,
        vsync: 5,
        vbp: 36,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 16,
    };

    pub const MODE_1440P60: Self = Self {
        pixel_clock_khz: 241_500,
        hactive: 2560,
        hfp: 48,
        hsync: 32,
        hbp: 80,
        vactive: 1440,
        vfp: 3,
        vsync: 5,
        vbp: 33,
        hsync_pos: true,
        vsync_pos: false,
        interlaced: false,
        vic: 0,
    };

    pub const MODE_4K30: Self = Self {
        pixel_clock_khz: 297_000,
        hactive: 3840,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 2160,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 95,
    };

    pub const MODE_4K60: Self = Self {
        pixel_clock_khz: 594_000,
        hactive: 3840,
        hfp: 176,
        hsync: 88,
        hbp: 296,
        vactive: 2160,
        vfp: 8,
        vsync: 10,
        vbp: 72,
        hsync_pos: true,
        vsync_pos: true,
        interlaced: false,
        vic: 97,
    };

    pub const fn htotal(&self) -> u32 {
        self.hactive as u32 + self.hfp as u32 + self.hsync as u32 + self.hbp as u32
    }

    pub const fn vtotal(&self) -> u32 {
        self.vactive as u32 + self.vfp as u32 + self.vsync as u32 + self.vbp as u32
    }

    pub const fn refresh_hz(&self) -> u32 {
        let pixels = self.htotal() * self.vtotal();
        if pixels == 0 {
            return 0;
        }
        ((self.pixel_clock_khz as u64 * 1000) / pixels as u64) as u32
    }

    pub fn validate(&self) -> Result<()> {
        Err("edid: not implemented")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EstablishedTiming {
    pub width: u16,
    pub height: u16,
    pub refresh_hz: u8,
    pub interlaced: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StandardAspect {
    Ratio16x10,
    Ratio4x3,
    Ratio5x4,
    Ratio16x9,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StandardTiming {
    pub width: u16,
    pub height: u16,
    pub refresh_hz: u8,
    pub aspect: StandardAspect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edid {
    pub manufacturer: [u8; 3],
    pub product_code: u16,
    pub serial_number: u32,
    pub version: u8,
    pub revision: u8,
    pub video_input: u8,
    pub extensions: u8,
    pub established: Vec<EstablishedTiming>,
    pub standard_timings: Vec<StandardTiming>,
    pub modes: Vec<Mode>,
    pub preferred_mode: Option<Mode>,
    pub max_tmds_clock_mhz: Option<u16>,
    pub supports_ycbcr420: bool,
    pub has_hdmi_vsdb: bool,
    pub has_hdmi_forum_vsdb: bool,
}

impl Edid {
    pub fn supports_mode(&self, _mode: &Mode) -> bool {
        false
    }
}

pub fn parse_dtd(_dtd: &[u8; 18]) -> Option<Mode> {
    None
}

pub fn cea_vic_mode(_vic: u8) -> Option<Mode> {
    None
}

pub fn parse(_bytes: &[u8]) -> Result<Edid> {
    Err("edid: not implemented")
}

pub fn select_initial_mode(_edid: &Edid) -> Option<Mode> {
    None
}
