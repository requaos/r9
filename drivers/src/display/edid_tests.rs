//! Host tests for the portable EDID 1.4 / CTA-861 parser.

use alloc::vec;
use alloc::vec::Vec;

use super::edid::*;

fn checksum(block: &mut [u8]) {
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

fn base_edid(
    dtds: &[Mode],
    established: [u8; 3],
    standard: &[(u8, u8)],
    extensions: u8,
) -> [u8; 128] {
    let mut block = [0u8; 128];
    block[..8].copy_from_slice(&EDID_HEADER);
    // "DEL" manufacturer: D=4, E=5, L=12.
    let mfg: u16 = ((4u16) << 10) | ((5u16) << 5) | 12;
    block[8..10].copy_from_slice(&mfg.to_be_bytes());
    block[10..12].copy_from_slice(&0xA0B1u16.to_le_bytes());
    block[12..16].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    block[16] = 1; // week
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
    block[35] = established[0];
    block[36] = established[1];
    block[37] = established[2];
    for (i, &(b0, b1)) in standard.iter().take(8).enumerate() {
        block[38 + i * 2] = b0;
        block[38 + i * 2 + 1] = b1;
    }
    for (i, mode) in dtds.iter().take(4).enumerate() {
        let off = 54 + i * 18;
        block[off..off + 18].copy_from_slice(&encode_dtd(mode));
    }
    block[126] = extensions;
    checksum(&mut block);
    block
}

fn standard_pair(width: u16, aspect: u8, refresh_hz: u8) -> (u8, u8) {
    let b0 = (width / 8 - 31) as u8;
    let b1 = (aspect << 6) | (refresh_hz - 60);
    (b0, b1)
}

struct CtaBuilder {
    data: Vec<u8>,
    dtds: Vec<Mode>,
}

impl CtaBuilder {
    fn new() -> Self {
        Self { data: Vec::new(), dtds: Vec::new() }
    }

    fn vdb(mut self, vics: &[u8]) -> Self {
        let mut block = vec![(2 << 5) | vics.len() as u8];
        block.extend_from_slice(vics);
        self.data.extend_from_slice(&block);
        self
    }

    fn raw_block(mut self, tag: u8, payload: &[u8]) -> Self {
        self.data.push((tag << 5) | payload.len() as u8);
        self.data.extend_from_slice(payload);
        self
    }

    fn ext_block(self, extended_tag: u8, payload: &[u8]) -> Self {
        let mut body = vec![extended_tag];
        body.extend_from_slice(payload);
        self.raw_block(7, &body)
    }

    fn dtd(mut self, mode: &Mode) -> Self {
        self.dtds.push(*mode);
        self
    }

    fn build(self) -> [u8; 128] {
        let mut ext = [0u8; 128];
        ext[0] = CTA_EXTENSION_TAG;
        ext[1] = 3;
        let dtd_offset = 4 + self.data.len();
        ext[2] = dtd_offset as u8;
        ext[3] = 0;
        ext[4..4 + self.data.len()].copy_from_slice(&self.data);
        for (i, mode) in self.dtds.iter().enumerate() {
            let off = dtd_offset + i * 18;
            if off + 18 > 127 {
                break;
            }
            let dtd = encode_dtd(mode);
            ext[off..off + 18].copy_from_slice(&dtd);
        }
        checksum(&mut ext);
        ext
    }
}

fn concat(base: &[u8; 128], ext: &[u8; 128]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(base);
    out.extend_from_slice(ext);
    out
}

#[test]
fn mode_constants_and_refresh_calculations() {
    let m = Mode::MODE_1080P60;
    assert_eq!(m.pixel_clock_khz, 148_500);
    assert_eq!((m.hactive, m.hfp, m.hsync, m.hbp), (1920, 88, 44, 148));
    assert_eq!((m.vactive, m.vfp, m.vsync, m.vbp), (1080, 4, 5, 36));
    assert!(m.hsync_pos && m.vsync_pos && !m.interlaced);
    assert_eq!(m.htotal(), 2200);
    assert_eq!(m.vtotal(), 1125);
    assert_eq!(m.refresh_hz(), 60);
    assert_eq!(m.validate(), Ok(()));

    assert_eq!(Mode::MODE_1440P60.htotal(), 2720);
    assert_eq!(Mode::MODE_1440P60.vtotal(), 1481);
    assert_eq!(Mode::MODE_1440P60.refresh_hz(), 59);

    assert_eq!(Mode::MODE_4K30.refresh_hz(), 30);
    assert_eq!(Mode::MODE_4K60.htotal(), 4400);
    assert_eq!(Mode::MODE_4K60.vtotal(), 2250);
    assert_eq!(Mode::MODE_4K60.refresh_hz(), 60);

    let bad = Mode { pixel_clock_khz: 0, ..m };
    assert!(bad.validate().is_err());
    let bad = Mode { hactive: 0, ..m };
    assert!(bad.validate().is_err());
    let bad = Mode { hsync: 0, ..m };
    assert!(bad.validate().is_err());
    let bad = Mode { hbp: 0, ..m };
    assert!(bad.validate().is_err());
}

#[test]
fn base_edid_parses_fields_dtd_standard_and_established() {
    let std = [standard_pair(1920, 3, 60), (0x01, 0x01), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)];
    // Established I: 640x480@60 (bit 5), 800x600@60 (bit 0).
    // Established II: 1024x768@60 (bit 3).
    let base = base_edid(&[Mode::MODE_1080P60], [0x21, 0x08, 0x00], &std, 0);
    let edid = parse(&base).expect("valid base EDID");

    assert_eq!(edid.manufacturer, *b"DEL");
    assert_eq!(edid.product_code, 0xA0B1);
    assert_eq!(edid.serial_number, 0x1234_5678);
    assert_eq!((edid.version, edid.revision), (1, 4));
    assert_eq!(edid.video_input, 0xA5);
    assert_eq!(edid.extensions, 0);
    assert_eq!(edid.max_tmds_clock_mhz, None);
    assert!(!edid.supports_ycbcr420);
    assert!(!edid.has_hdmi_vsdb && !edid.has_hdmi_forum_vsdb);

    assert!(edid.established.contains(&EstablishedTiming {
        width: 640,
        height: 480,
        refresh_hz: 60,
        interlaced: false,
    }));
    assert!(edid.established.contains(&EstablishedTiming {
        width: 800,
        height: 600,
        refresh_hz: 60,
        interlaced: false,
    }));
    assert!(edid.established.contains(&EstablishedTiming {
        width: 1024,
        height: 768,
        refresh_hz: 60,
        interlaced: false,
    }));

    assert_eq!(edid.standard_timings.len(), 1);
    assert_eq!(
        edid.standard_timings[0],
        StandardTiming {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            aspect: StandardAspect::Ratio16x9,
        }
    );

    assert_eq!(edid.modes.len(), 1);
    let mode = edid.modes[0];
    assert_eq!(mode.pixel_clock_khz, 148_500);
    assert_eq!((mode.hactive, mode.hfp, mode.hsync, mode.hbp), (1920, 88, 44, 148));
    assert_eq!((mode.vactive, mode.vfp, mode.vsync, mode.vbp), (1080, 4, 5, 36));
    assert!(mode.hsync_pos && mode.vsync_pos && !mode.interlaced);
    assert_eq!(mode.vic, 0, "DTD modes carry no CTA VIC");
    assert!(edid.supports_mode(&Mode::MODE_1080P60));
    assert_eq!(edid.preferred_mode, Some(mode));
    assert_eq!(select_initial_mode(&edid), Some(Mode::MODE_1080P60));
}

#[test]
fn cta_extension_parses_1080p_1440p_and_4k_modes() {
    let base = base_edid(&[Mode::MODE_1440P60], [0, 0, 0], &[], 1);
    // VIC 16 native + 95 (4K30) + 97 (4K60 TMDS 4:2:0) + unsupported 103 (8K, dropped).
    let ext = CtaBuilder::new()
        .vdb(&[0x80 | 16, 95, 97, 103])
        .dtd(&Mode::MODE_1440P60)
        .build();
    let bytes = concat(&base, &ext);
    let edid = parse(&bytes).expect("valid EDID + CTA");

    assert_eq!(edid.extensions, 1);
    assert!(edid.modes.iter().any(|m| m.vic == 16 && m.hactive == 1920 && m.vactive == 1080));
    assert!(edid.modes.iter().any(|m| m.vic == 95));
    assert!(edid.modes.iter().any(|m| m.vic == 97));
    assert!(!edid.modes.iter().any(|m| m.vic == 103), "8K VIC must not be claimed");
    assert_eq!(cea_vic_mode(16), Some(Mode::MODE_1080P60));
    assert_eq!(cea_vic_mode(95), Some(Mode::MODE_4K30));
    assert_eq!(cea_vic_mode(97), Some(Mode::MODE_4K60));
    assert_eq!(cea_vic_mode(103), None);

    let dtd_1440 = edid
        .modes
        .iter()
        .find(|m| m.hactive == 2560 && m.vactive == 1440)
        .expect("1440p DTD mode");
    assert_eq!(dtd_1440.pixel_clock_khz, 241_500);
    assert_eq!((dtd_1440.hfp, dtd_1440.hsync, dtd_1440.hbp), (48, 32, 80));
    assert_eq!((dtd_1440.vfp, dtd_1440.vsync, dtd_1440.vbp), (3, 5, 33));
    assert!(dtd_1440.hsync_pos && !dtd_1440.vsync_pos);
    assert_eq!(dtd_1440.vic, 0);

    let k4 = cea_vic_mode(97).unwrap();
    assert_eq!(k4.pixel_clock_khz, 594_000);
    assert_eq!((k4.hactive, k4.vactive), (3840, 2160));
    assert_eq!((k4.hfp, k4.hsync, k4.hbp), (176, 88, 296));
    assert_eq!((k4.vfp, k4.vsync, k4.vbp), (8, 10, 72));
    assert_eq!(select_initial_mode(&edid), Some(Mode::MODE_1080P60));
}

#[test]
fn cta_hdmi_vsdb_and_ycbcr420_parsing() {
    let base = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 1);
    // HDMI VSDB: OUI 03 0c 00, phys addr A=1 B=2, max TMDS 60*5=300MHz, flags 0x00.
    let hdmi_vsdb = [0x03, 0x0C, 0x00, 0x10, 0x00, 60, 0x00];
    let hf_vsdb = [0xD8, 0x5D, 0xC4, 0x01, 0x00];
    let ext = CtaBuilder::new()
        .vdb(&[16, 97])
        .raw_block(3, &hdmi_vsdb)
        .raw_block(3, &hf_vsdb)
        .ext_block(0x0F, &[0x02])
        .build();
    let bytes = concat(&base, &ext);
    let edid = parse(&bytes).expect("valid CTA with VSDB/Y420");

    assert!(edid.has_hdmi_vsdb);
    assert!(edid.has_hdmi_forum_vsdb);
    assert_eq!(edid.max_tmds_clock_mhz, Some(300));
    assert!(edid.supports_ycbcr420);

    // No max TMDS byte (0) is reported as unknown, not 0 MHz.
    let base2 = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 1);
    let ext2 = CtaBuilder::new().raw_block(3, &[0x03, 0x0C, 0x00, 0x10, 0x00, 0]).build();
    let bytes2 = concat(&base2, &ext2);
    let edid2 = parse(&bytes2).unwrap();
    assert_eq!(edid2.max_tmds_clock_mhz, None);
}

#[test]
fn rejects_empty_truncated_and_bad_checksum_blocks() {
    assert!(parse(&[]).is_err());
    assert!(parse(&[0u8; 64]).is_err());
    assert!(parse(&[0u8; 127]).is_err());

    let mut base = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 0);
    base[127] ^= 0x01;
    assert!(parse(&base).unwrap_err().contains("checksum"));

    let mut bad_header = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 0);
    bad_header[0] = 0x55;
    checksum(&mut bad_header);
    assert!(parse(&bad_header).is_err());

    // Base declares one extension but only 128 bytes are supplied.
    let base_ext = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 1);
    assert!(parse(&base_ext).unwrap_err().contains("truncated"));

    // Extension checksum corrupted.
    let ext = CtaBuilder::new().vdb(&[16]).build();
    let mut bytes = concat(&base_ext, &ext);
    bytes[128 + 127] ^= 0x80;
    assert!(parse(&bytes).unwrap_err().contains("checksum"));

    // Truncated CTA data block: length byte claims 8 vics but only 2 follow.
    let base_ext2 = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 1);
    let mut ext2 = [0u8; 128];
    ext2[0] = CTA_EXTENSION_TAG;
    ext2[1] = 3;
    ext2[2] = 10;
    ext2[4] = (2 << 5) | 8;
    ext2[5] = 16;
    ext2[6] = 95;
    checksum(&mut ext2);
    let bytes2 = concat(&base_ext2, &ext2);
    assert!(parse(&bytes2).is_err());

    // Unsupported base version.
    let mut bad_version = base_edid(&[Mode::MODE_1080P60], [0, 0, 0], &[], 0);
    bad_version[18] = 2;
    checksum(&mut bad_version);
    assert!(parse(&bad_version).is_err());
}

#[test]
fn dtd_edge_cases_and_initial_mode_selection() {
    // Monitor descriptor (pixel clock 0) does not parse as a video mode.
    assert_eq_none(parse_dtd(&[0u8; 18]));

    let mut bad = encode_dtd(&Mode::MODE_1080P60);
    bad[0] = 0;
    bad[1] = 0;
    assert_eq!(parse_dtd(&bad), None);

    // Truncated hblank (hfp + hsync > hblank) rejected.
    let mut invalid = encode_dtd(&Mode::MODE_1080P60);
    invalid[3] = 10;
    invalid[4] &= 0xf0;
    assert_eq!(parse_dtd(&invalid), None);

    // Only 1440p DTD: selection falls back to preferred mode.
    let only_1440 = base_edid(&[Mode::MODE_1440P60], [0, 0, 0], &[], 0);
    let edid = parse(&only_1440).unwrap();
    let chosen = select_initial_mode(&edid).expect("1440p fallback");
    assert_eq!(chosen.hactive, 2560);
    assert_eq!(chosen.vactive, 1440);
    assert_eq!(chosen.pixel_clock_khz, 241_500);

    // No modes at all: no initial mode.
    let empty = base_edid(&[], [0, 0, 0], &[], 0);
    let edid = parse(&empty).unwrap();
    assert_eq!(select_initial_mode(&edid), None);
    assert!(!edid.supports_mode(&Mode::MODE_1080P60));
}

fn assert_eq_none<T: core::fmt::Debug>(v: Option<T>) {
    assert!(v.is_none());
}

#[test]
fn realistic_256_byte_edid_vector() {
    // Fixed base + CTA-861 vector: 1080p60 DTD + 4K30/4K60 VICs, HDMI VSDB
    // advertising 300 MHz max TMDS, standard timing and established timings.
    let std = [standard_pair(1920, 3, 60), (0x01, 0x01), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0), (0, 0)];
    let base = base_edid(&[Mode::MODE_1080P60], [0x21, 0x08, 0x00], &std, 1);
    let ext = CtaBuilder::new()
        .vdb(&[0x80 | 16, 95, 97])
        .raw_block(3, &[0x03, 0x0C, 0x00, 0x10, 0x00, 60, 0x00])
        .ext_block(0x0F, &[0x02])
        .dtd(&Mode::MODE_1440P60)
        .build();
    assert_eq!(base.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
    assert_eq!(ext.iter().fold(0u8, |a, &b| a.wrapping_add(b)), 0);
    let bytes = concat(&base, &ext);
    assert_eq!(bytes.len(), 256);
    let edid = parse(&bytes).expect("realistic 256-byte EDID");
    assert_eq!(edid.manufacturer, *b"DEL");
    assert_eq!(edid.max_tmds_clock_mhz, Some(300));
    assert_eq!(select_initial_mode(&edid), Some(Mode::MODE_1080P60));
    assert!(edid.modes.iter().any(|m| m.hactive == 2560 && m.vactive == 1440));
    assert!(edid.modes.iter().any(|m| m.hactive == 3840 && m.vactive == 2160 && m.refresh_hz() == 30));
    assert!(edid.modes.iter().any(|m| m.hactive == 3840 && m.vactive == 2160 && m.refresh_hz() == 60));
}
