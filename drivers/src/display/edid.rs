//! Portable EDID 1.4 / CTA-861 parser for the Orange Pi 5 Pro native HDMI path.
//!
//! Parses the 128-byte base block (header, checksum, established/standard
//! timings, detailed timing descriptors) and CTA-861 extension blocks (video
//! data blocks, HDMI/HF VSDBs, YCbCr 4:2:0 capability, extension DTDs).
//! Only TMDS-era CTA VICs and timings up to 4K60 are modelled; VICs above the
//! CTA-861-F range (8K/FRL) are ignored rather than claimed.

#![forbid(unsafe_code)]

use alloc::vec::Vec;
use port::Result;

pub const EDID_BLOCK_LEN: usize = 128;
pub const EDID_HEADER: [u8; 8] = [0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00];
pub const CTA_EXTENSION_TAG: u8 = 0x02;
/// HDMI Licensing VSDB OUI (`0x000c03`) in EDID byte order.
pub const HDMI_IEEE_OUI: [u8; 3] = [0x03, 0x0C, 0x00];
/// HDMI Forum VSDB OUI (`0xc45dd8`) in EDID byte order.
pub const HDMI_FORUM_OUI: [u8; 3] = [0xD8, 0x5D, 0xC4];

const MAX_DTD_COUNT: usize = 8;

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
    /// CTA-861 VIC 16: 1920x1080p60, 148.5 MHz, H 1920/88/44/148, V 1080/4/5/36, +/+.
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

    /// CVT-RB 2560x1440p60, 241.5 MHz, H 2560/48/32/80, V 1440/3/5/33, +H/-V.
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

    /// CTA-861 VIC 95: 3840x2160p30, 297 MHz, +/+.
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

    /// 3840x2160p60 TMDS (594 MHz; CTA VIC 97 is the 4:2:0 TMDS entry).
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
        let pixels = self.htotal() as u64 * self.vtotal() as u64;
        if pixels == 0 {
            return 0;
        }
        ((self.pixel_clock_khz as u64 * 1000) / pixels) as u32
    }

    pub fn validate(&self) -> Result<()> {
        if self.pixel_clock_khz == 0 {
            return Err("edid: mode has zero pixel clock");
        }
        if self.hactive == 0 || self.vactive == 0 {
            return Err("edid: mode has zero active dimension");
        }
        if self.hsync == 0 || self.vsync == 0 {
            return Err("edid: mode has zero sync width");
        }
        if self.hbp == 0 || self.vbp == 0 {
            return Err("edid: mode has zero back porch");
        }
        if self.htotal() > u32::from(u16::MAX) || self.vtotal() > u32::from(u16::MAX) {
            return Err("edid: mode total exceeds 16 bits");
        }
        Ok(())
    }

    /// True when both modes describe the same resolution and refresh rate.
    pub fn matches_resolution_refresh(&self, other: &Mode) -> bool {
        self.hactive == other.hactive
            && self.vactive == other.vactive
            && self.interlaced == other.interlaced
            && self.refresh_hz().abs_diff(other.refresh_hz()) <= 1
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
    pub fn supports_mode(&self, mode: &Mode) -> bool {
        self.modes.iter().any(|m| m.matches_resolution_refresh(mode))
    }
}

const ESTABLISHED_I: [(u8, u16, u16, u8, bool); 8] = [
    (0x80, 720, 400, 70, false),
    (0x40, 720, 400, 88, false),
    (0x20, 640, 480, 60, false),
    (0x10, 640, 480, 67, false),
    (0x08, 640, 480, 72, false),
    (0x04, 640, 480, 75, false),
    (0x02, 800, 600, 56, false),
    (0x01, 800, 600, 60, false),
];

const ESTABLISHED_II: [(u8, u16, u16, u8, bool); 8] = [
    (0x80, 800, 600, 72, false),
    (0x40, 800, 600, 75, false),
    (0x20, 832, 624, 75, false),
    (0x10, 1024, 768, 87, true),
    (0x08, 1024, 768, 60, false),
    (0x04, 1024, 768, 70, false),
    (0x02, 1024, 768, 75, false),
    (0x01, 1280, 1024, 75, false),
];

const DTD_OFFSETS: [usize; 4] = [54, 72, 90, 108];

pub fn parse_dtd(dtd: &[u8; 18]) -> Option<Mode> {
    let pixel_clock_10khz = u16::from_le_bytes([dtd[0], dtd[1]]);
    if pixel_clock_10khz == 0 {
        return None;
    }
    let hactive = u16::from(dtd[2]) | (u16::from(dtd[4] & 0xF0) << 4);
    let hblank = u16::from(dtd[3]) | (u16::from(dtd[4] & 0x0F) << 8);
    let vactive = u16::from(dtd[5]) | (u16::from(dtd[7] & 0xF0) << 4);
    let vblank = u16::from(dtd[6]) | (u16::from(dtd[7] & 0x0F) << 8);

    let hfp = u16::from(dtd[8]) | (u16::from((dtd[11] >> 6) & 0x03) << 8);
    let hsync = u16::from(dtd[9]) | (u16::from((dtd[11] >> 4) & 0x03) << 8);
    let vfp = u16::from((dtd[10] >> 4) & 0x0F) | (u16::from((dtd[11] >> 2) & 0x03) << 4);
    let vsync = u16::from(dtd[10] & 0x0F) | (u16::from(dtd[11] & 0x03) << 4);
    let hbp = hblank.checked_sub(hfp.checked_add(hsync)?)?;
    let vbp = vblank.checked_sub(vfp.checked_add(vsync)?)?;

    let flags = dtd[17];
    let digital_separate = (flags & 0x18) == 0x18;
    let mode = Mode {
        pixel_clock_khz: u32::from(pixel_clock_10khz) * 10,
        hactive,
        hfp,
        hsync,
        hbp,
        vactive,
        vfp,
        vsync,
        vbp,
        hsync_pos: digital_separate && (flags & 0x02) != 0,
        vsync_pos: digital_separate && (flags & 0x04) != 0,
        interlaced: flags & 0x80 != 0,
        vic: 0,
    };
    mode.validate().ok()?;
    Some(mode)
}

/// CTA-861 video identification codes modelled by this driver (TMDS only).
pub fn cea_vic_mode(vic: u8) -> Option<Mode> {
    match vic {
        4 => Some(Mode {
            pixel_clock_khz: 74_250,
            hactive: 1280,
            hfp: 110,
            hsync: 40,
            hbp: 220,
            vactive: 720,
            vfp: 5,
            vsync: 5,
            vbp: 20,
            hsync_pos: true,
            vsync_pos: true,
            interlaced: false,
            vic: 4,
        }),
        16 => Some(Mode::MODE_1080P60),
        34 => Some(Mode {
            pixel_clock_khz: 74_250,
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
            vic: 34,
        }),
        95 => Some(Mode::MODE_4K30),
        97 => Some(Mode::MODE_4K60),
        _ => None,
    }
}

fn checksum_valid(block: &[u8]) -> bool {
    block.iter().fold(0u8, |acc, &b| acc.wrapping_add(b)) == 0
}

fn decode_manufacturer(raw: u16) -> [u8; 3] {
    let decode = |v: u16| -> u8 {
        if (1..=26).contains(&v) { b'A' + (v as u8 - 1) } else { b'?' }
    };
    [decode((raw >> 10) & 0x1F), decode((raw >> 5) & 0x1F), decode(raw & 0x1F)]
}

fn parse_established(block: &[u8]) -> Vec<EstablishedTiming> {
    let mut out = Vec::new();
    let byte_i = block[35];
    let byte_ii = block[36];
    for &(bit, width, height, refresh_hz, interlaced) in &ESTABLISHED_I {
        if byte_i & bit != 0 {
            out.push(EstablishedTiming { width, height, refresh_hz, interlaced });
        }
    }
    for &(bit, width, height, refresh_hz, interlaced) in &ESTABLISHED_II {
        if byte_ii & bit != 0 {
            out.push(EstablishedTiming { width, height, refresh_hz, interlaced });
        }
    }
    if block[37] & 0x80 != 0 {
        out.push(EstablishedTiming { width: 1152, height: 870, refresh_hz: 75, interlaced: false });
    }
    out
}

fn parse_standard_timings(block: &[u8]) -> Vec<StandardTiming> {
    let mut out = Vec::new();
    for pair in block[38..54].chunks_exact(2) {
        let (b0, b1) = (pair[0], pair[1]);
        if b0 == 0 || (b0 == 0x01 && b1 == 0x01) {
            continue;
        }
        let width = (u16::from(b0) + 31) * 8;
        let (aspect, height) = match b1 >> 6 {
            0 => (StandardAspect::Ratio16x10, width * 5 / 8),
            1 => (StandardAspect::Ratio4x3, width * 3 / 4),
            2 => (StandardAspect::Ratio5x4, (width * 4 + 2) / 5),
            _ => (StandardAspect::Ratio16x9, width * 9 / 16),
        };
        out.push(StandardTiming {
            width,
            height,
            refresh_hz: (b1 & 0x3F) + 60,
            aspect,
        });
    }
    out
}

struct ExtState<'a> {
    edid: &'a mut Edid,
}

fn parse_cta_extension(block: &[u8], state: &mut ExtState<'_>) -> Result<()> {
    let dtd_offset = block[2] as usize;
    if dtd_offset < 4 || dtd_offset >= EDID_BLOCK_LEN {
        return Err("edid: invalid CTA DTD offset");
    }
    let mut index = 4usize;
    while index < dtd_offset {
        let header = block[index];
        if header == 0 {
            break;
        }
        let tag = header >> 5;
        let len = usize::from(header & 0x1F);
        index += 1;
        let end = index.checked_add(len).ok_or("edid: CTA data block overflow")?;
        if end > dtd_offset || end > EDID_BLOCK_LEN {
            return Err("edid: truncated CTA data block");
        }
        let data = &block[index..end];
        index = end;
        match tag {
            2 => {
                for &svd in data {
                    let vic = svd & 0x7F;
                    if let Some(mode) = cea_vic_mode(vic) {
                        if state.edid.modes.len() < MAX_DTD_COUNT + 32 {
                            state.edid.modes.push(mode);
                        }
                    }
                }
            }
            3 => {
                if data.len() >= 5 && data[..3] == HDMI_IEEE_OUI {
                    state.edid.has_hdmi_vsdb = true;
                    if data.len() >= 6 && data[5] != 0 {
                        state.edid.max_tmds_clock_mhz = Some(u16::from(data[5]) * 5);
                    }
                } else if data.len() >= 3 && data[..3] == HDMI_FORUM_OUI {
                    state.edid.has_hdmi_forum_vsdb = true;
                }
            }
            7 => {
                if let Some(&ext_tag) = data.first() {
                    match ext_tag {
                        0x0E if data.len() >= 2 => {
                            state.edid.supports_ycbcr420 = true;
                        }
                        0x0F if data.len() >= 2 => {
                            if data[1..].iter().any(|&b| b != 0) {
                                state.edid.supports_ycbcr420 = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    let mut offset = dtd_offset;
    while offset + 18 <= EDID_BLOCK_LEN {
        if block[offset] == 0 && block[offset + 1] == 0 {
            break;
        }
        let dtd: [u8; 18] = block[offset..offset + 18]
            .try_into()
            .map_err(|_| "edid: truncated CTA DTD")?;
        if let Some(mode) = parse_dtd(&dtd) {
            if state.edid.modes.len() < MAX_DTD_COUNT + 32 {
                state.edid.modes.push(mode);
            }
        }
        offset += 18;
    }
    Ok(())
}

pub fn parse(bytes: &[u8]) -> Result<Edid> {
    if bytes.len() < EDID_BLOCK_LEN {
        return Err("edid: truncated base block");
    }
    let base = &bytes[..EDID_BLOCK_LEN];
    if base[..8] != EDID_HEADER {
        return Err("edid: invalid header");
    }
    if !checksum_valid(base) {
        return Err("edid: base checksum mismatch");
    }
    if base[18] != 1 {
        return Err("edid: unsupported version");
    }
    let extensions = base[126];
    let required = EDID_BLOCK_LEN
        .checked_mul(1 + usize::from(extensions))
        .ok_or("edid: extension count overflow")?;
    if bytes.len() < required {
        return Err("edid: truncated extension block");
    }

    let mut edid = Edid {
        manufacturer: decode_manufacturer(u16::from_be_bytes([base[8], base[9]])),
        product_code: u16::from_le_bytes([base[10], base[11]]),
        serial_number: u32::from_le_bytes([base[12], base[13], base[14], base[15]]),
        version: base[18],
        revision: base[19],
        video_input: base[20],
        extensions,
        established: parse_established(base),
        standard_timings: parse_standard_timings(base),
        modes: Vec::new(),
        preferred_mode: None,
        max_tmds_clock_mhz: None,
        supports_ycbcr420: false,
        has_hdmi_vsdb: false,
        has_hdmi_forum_vsdb: false,
    };

    for &offset in &DTD_OFFSETS {
        let dtd: [u8; 18] = base[offset..offset + 18]
            .try_into()
            .map_err(|_| "edid: truncated base DTD")?;
        if let Some(mode) = parse_dtd(&dtd) {
            if edid.preferred_mode.is_none() {
                edid.preferred_mode = Some(mode);
            }
            edid.modes.push(mode);
        }
    }

    for index in 1..=usize::from(extensions) {
        let start = index * EDID_BLOCK_LEN;
        let block = &bytes[start..start + EDID_BLOCK_LEN];
        if !checksum_valid(block) {
            return Err("edid: extension checksum mismatch");
        }
        if block[0] == CTA_EXTENSION_TAG {
            let mut state = ExtState { edid: &mut edid };
            parse_cta_extension(block, &mut state)?;
        }
    }
    Ok(edid)
}

pub fn select_initial_mode(edid: &Edid) -> Option<Mode> {
    if edid.supports_mode(&Mode::MODE_1080P60) {
        return Some(Mode::MODE_1080P60);
    }
    if let Some(preferred) = edid.preferred_mode {
        if !preferred.interlaced {
            return Some(preferred);
        }
    }
    edid.modes.iter().copied().find(|mode| !mode.interlaced)
}
