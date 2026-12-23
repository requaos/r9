//! Broadcom BCM43456 (AP6256) FullMAC Wi-Fi core over SDIO.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use port::Result;
use crate::ap6256_bt_wpa::wpa2::{
    self, EapolKeyFrame, InstalledKeys, KEY_INFO_ACK, KEY_INFO_MIC, Wpa2Supplicant,
};
use port::netif::{WifiLinkInfo, WifiScanEntry, WifiSecurity, normalize_scan_entries};

pub const SDIO_FUNC0: u8 = 0;
pub const SDIO_FUNC1: u8 = 1;
pub const SDIO_FUNC2: u8 = 2;

pub const CCCR_IOEX: u32 = 0x02;
pub const CCCR_IORX: u32 = 0x03;
pub const CCCR_INTX: u32 = 0x04;
pub const CCCR_BUS_IF_CTRL: u32 = 0x07;
pub const CCCR_HIGH_SPEED: u32 = 0x13;

pub const IOEX_FUNC1: u8 = 1 << 1;
pub const IOEX_FUNC2: u8 = 1 << 2;
pub const IORX_FUNC1: u8 = 1 << 1;
pub const F2_READY: u8 = 1 << 2;
pub const INTX_IENM: u8 = 1 << 0;
pub const INTX_IEN1: u8 = 1 << 1;
pub const INTX_IEN2: u8 = 1 << 2;
pub const BUS_IF_CTRL_4BIT: u8 = 1 << 1;
pub const HIGH_SPEED_ENABLE: u8 = 1 << 0;

pub const SDIO_F1_BLOCK_SIZE: u16 = 64;
pub const SDIO_F2_BLOCK_SIZE: u16 = 512;
pub const FBR_FUNC1_BLOCK_SIZE_LO: u32 = 0x110;
pub const FBR_FUNC1_BLOCK_SIZE_HI: u32 = 0x111;
pub const FBR_FUNC2_BLOCK_SIZE_LO: u32 = 0x210;
pub const FBR_FUNC2_BLOCK_SIZE_HI: u32 = 0x211;

pub const SBSDIO_FUNC1_SBADDRLOW: u32 = 0x1000A;
pub const SBSDIO_FUNC1_SBADDRMID: u32 = 0x1000B;
pub const SBSDIO_FUNC1_SBADDRHIGH: u32 = 0x1000C;
pub const SBSDIO_FUNC1_CHIPCLKCSR: u32 = 0x1000E;

pub const SBSDIO_FORCE_ALP: u8 = 0x01;
pub const SBSDIO_FORCE_HT: u8 = 0x02;
pub const SBSDIO_FORCE_ILP: u8 = 0x04;
pub const SBSDIO_ALP_AVAIL_REQ: u8 = 0x08;
pub const SBSDIO_HT_AVAIL_REQ: u8 = 0x10;
pub const SBSDIO_FORCE_HW_CLKREQ_OFF: u8 = 0x20;
pub const SBSDIO_ALP_AVAIL: u8 = 0x40;
pub const SBSDIO_HT_AVAIL: u8 = 0x80;

pub const SBSDIO_SB_OFT_ADDR_MASK: u32 = 0x07FFF;
pub const SBSDIO_SB_ACCESS_2_4B_FLAG: u32 = 0x08000;
pub const SBSDIO_SB_WINDOW_SIZE: u32 = 0x08000;
pub const SBSDIO_SBWINDOW_MASK: u32 = 0xFFFF_8000;

pub const CHIPCOMMON_BASE: u32 = 0x1800_0000;
pub const CHIPCOMMON_CHIPID: u32 = CHIPCOMMON_BASE;
pub const CHIPCOMMON_EROMPTR: u32 = CHIPCOMMON_BASE + 0xFC;
pub const BCMA_CORE_ARM_CR4: u16 = 0x83E;
pub const BCM43456_CHIP_ID: u32 = 0x4345;
pub const CHIP_ID_MASK: u32 = 0xFFFF;
pub const BCM43456_SOCRAM_BASE: u32 = 0x0019_8000;
pub const BCM43456_SOCRAM_SIZE: u32 = 0xC8000;

pub const BCMA_IOCTL: u32 = 0x0408;
pub const BCMA_RESET_CTL: u32 = 0x0800;
pub const BCMA_RESET_CTL_RESET: u32 = 0x0001;
pub const BCMA_IOCTL_CLK: u32 = 0x0001;
pub const BCMA_IOCTL_FGC: u32 = 0x0002;
pub const ARMCR4_BCMA_IOCTL_CPUHALT: u32 = 0x0020;
pub const BCM43456_CR4_WRAP_BASE: u32 = 0x1810_2000;

pub const SDPCM_HW_HDR_LEN: usize = 4;
pub const SDPCM_SW_HDR_LEN: usize = 8;
pub const SDPCM_HDR_LEN: usize = 12;
pub const SDPCM_SEQ_MASK: u32 = 0x0000_00FF;
pub const SDPCM_CHANNEL_MASK: u32 = 0x0000_0F00;
pub const SDPCM_CHANNEL_SHIFT: u32 = 8;
pub const SDPCM_NEXTLEN_SHIFT: u32 = 16;
pub const SDPCM_DOFFSET_SHIFT: u32 = 24;
pub const SDPCM_WINDOW_SHIFT: u32 = 8;
pub const SDPCM_CONTROL_CHANNEL: u8 = 0;
pub const SDPCM_EVENT_CHANNEL: u8 = 1;
pub const SDPCM_DATA_CHANNEL: u8 = 2;
pub const SDPCM_TEST_CHANNEL: u8 = 15;
pub const SDPCM_PROT_VERSION: u32 = 4;
pub const SDPCM_MAX_FRAME: usize = 2048;
pub const SDPCM_RX_FIRST_READ: usize = 64;
pub const SDPCM_FLOW_CTRL_PRIO0: u8 = 0x01;

pub const BCDC_CTRL_HDR_LEN: usize = 16;
pub const BCDC_DATA_HDR_LEN: usize = 4;
pub const BCDC_PROTO_VER: u8 = 2;
pub const BCDC_DATA_FLAGS: u8 = BCDC_PROTO_VER << 4;
pub const BCDC_FLAG_VER_MASK: u8 = 0xF0;
pub const BCDC_DCMD_ERROR: u32 = 0x01;
pub const BCDC_DCMD_SET: u32 = 0x02;
pub const BCDC_DCMD_IF_MASK: u32 = 0xF000;
pub const BCDC_DCMD_ID_MASK: u32 = 0xFFFF_0000;
pub const BCDC_DCMD_ID_SHIFT: u32 = 16;

pub const BRCMF_C_UP: u32 = 2;
pub const BRCMF_C_SET_INFRA: u32 = 20;
pub const BRCMF_C_SET_AUTH: u32 = 22;
pub const BRCMF_C_SET_SSID: u32 = 26;
pub const BRCMF_C_SET_KEY: u32 = 45;
pub const BRCMF_C_SCAN: u32 = 50;
pub const BRCMF_C_DISASSOC: u32 = 52;
pub const BRCMF_C_GET_BSSID: u32 = 23;
pub const BRCMF_C_GET_SSID: u32 = 25;
pub const BRCMF_C_SET_WSEC: u32 = 134;
pub const BRCMF_C_SET_WPA_AUTH: u32 = 165;
pub const BRCMF_C_GET_VAR: u32 = 262;
pub const BRCMF_C_SET_VAR: u32 = 263;
pub const BRCMF_C_SET_WSEC_PMK: u32 = 268;
pub const BRCMF_WSEC_PASSPHRASE: u16 = 1;

pub const BRCMF_E_SET_SSID: u32 = 0;
pub const BRCMF_E_AUTH: u32 = 3;
pub const BRCMF_E_DEAUTH: u32 = 5;
pub const BRCMF_E_DEAUTH_IND: u32 = 6;
pub const BRCMF_E_ASSOC: u32 = 7;
pub const BRCMF_E_DISASSOC: u32 = 11;
pub const BRCMF_E_DISASSOC_IND: u32 = 12;
pub const BRCMF_E_LINK: u32 = 16;
pub const BRCMF_E_SCAN_COMPLETE: u32 = 31;
pub const BRCMF_E_SCAN_COMPLETE_V2: u32 = 26;
pub const BRCMF_E_PSK_SUP: u32 = 46;
pub const BRCMF_E_ESCAN_RESULT: u32 = 69;
pub const BRCMF_E_STATUS_SUCCESS: u32 = 0;
pub const BRCMF_E_STATUS_NO_NETWORKS: u32 = 3;
pub const BRCMF_E_STATUS_PARTIAL: u32 = 8;
pub const BRCMF_EVENT_MSG_LINK: u16 = 1 << 0;
pub const BRCMF_SUP_KEYED: u32 = 6;
pub const BRCMF_SUP_BAD_KEY: u32 = 10;
pub const BRCMF_SUP_TIMEOUT: u32 = 11;
pub const BCM_EVENT_HDR_LEN: usize = 48;
pub const ESCAN_RESULT_HDR_LEN: usize = 12;
pub const BSS_INFO_HDR_LEN: usize = 64;
pub const CAPABILITY_PRIVACY: u16 = 1 << 4;

pub const WEP_ENABLED: u32 = 0x0001;
pub const TKIP_ENABLED: u32 = 0x0002;
pub const AES_ENABLED: u32 = 0x0004;
pub const WPA_AUTH_DISABLED: u32 = 0x0000;
pub const WPA_AUTH_UNSPECIFIED: u32 = 0x0002;
pub const WPA_AUTH_PSK: u32 = 0x0004;
pub const WPA2_AUTH_UNSPECIFIED: u32 = 0x0040;
pub const WPA2_AUTH_PSK: u32 = 0x0080;
pub const WPA2_AUTH_PSK_SHA256: u32 = 0x8000;

pub const CRYPTO_ALGO_AES_CCM: u32 = 4;
pub const BRCMF_KEY_FLAG_PRIMARY: u32 = 1 << 1;
pub const BRCMF_MAX_DEFAULT_KEYS: u8 = 4;
pub const WSEC_KEY_LEN: usize = 164;
pub const SSID_MAX_LEN: usize = 32;
pub const SSID_LE_LEN: usize = 36;
pub const ETH_HDR_LEN: usize = 14;
pub const ETH_TYPE_BRCM_EVENT: u16 = 0x886C;

const F2_FIFO_ADDR: u32 = SBSDIO_SB_ACCESS_2_4B_FLAG;
const RX_CONTROL_SKIP_LIMIT: u32 = 8;

pub trait SdioBus {
    fn cmd52_read(&mut self, func: u8, addr: u32) -> port::Result<u8>;
    fn cmd52_write(&mut self, func: u8, addr: u32, val: u8) -> port::Result<()>;
    fn cmd53_read(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        buf: &mut [u8],
    ) -> port::Result<()>;
    fn cmd53_write(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        data: &[u8],
    ) -> port::Result<()>;
    fn delay_us(&mut self, us: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SdpcmHeader {
    pub len: u16,
    pub seq: u8,
    pub channel: u8,
    pub next_len: u8,
    pub data_off: u8,
    pub flow_ctrl: u8,
    pub max_seq: u8,
}

impl SdpcmHeader {
    pub fn parse(buf: &[u8]) -> Result<Self> {
        if buf.len() < SDPCM_HDR_LEN {
            return Err("brcmf: short sdpcm header");
        }
        let len = u16::from_le_bytes([buf[0], buf[1]]);
        let checksum = u16::from_le_bytes([buf[2], buf[3]]);
        if len == 0 && checksum == 0 {
            return Err("brcmf: empty sdpcm header");
        }
        if checksum != !len {
            return Err("brcmf: sdpcm checksum mismatch");
        }
        if usize::from(len) < SDPCM_HDR_LEN {
            return Err("brcmf: sdpcm length too small");
        }
        let sw0 = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
        let sw1 = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let hdr = Self {
            len,
            seq: seq_byte(sw0),
            channel: channel_of(sw0),
            next_len: ((sw0 >> SDPCM_NEXTLEN_SHIFT) & 0xFF) as u8,
            data_off: ((sw0 >> SDPCM_DOFFSET_SHIFT) & 0xFF) as u8,
            flow_ctrl: (sw1 & 0xFF) as u8,
            max_seq: ((sw1 >> SDPCM_WINDOW_SHIFT) & 0xFF) as u8,
        };
        if usize::from(hdr.data_off) < SDPCM_HDR_LEN || u16::from(hdr.data_off) > len {
            return Err("brcmf: sdpcm bad data offset");
        }
        Ok(hdr)
    }

    pub fn encode(&self) -> [u8; SDPCM_HDR_LEN] {
        let mut out = [0u8; SDPCM_HDR_LEN];
        out[0..2].copy_from_slice(&self.len.to_le_bytes());
        out[2..4].copy_from_slice(&(!self.len).to_le_bytes());
        let sw0 = u32::from(self.seq)
            | ((u32::from(self.channel) & 0x0F) << SDPCM_CHANNEL_SHIFT)
            | (u32::from(self.next_len) << SDPCM_NEXTLEN_SHIFT)
            | (u32::from(self.data_off) << SDPCM_DOFFSET_SHIFT);
        let sw1 = u32::from(self.flow_ctrl) | (u32::from(self.max_seq) << SDPCM_WINDOW_SHIFT);
        out[4..8].copy_from_slice(&sw0.to_le_bytes());
        out[8..12].copy_from_slice(&sw1.to_le_bytes());
        out
    }
}

fn seq_byte(sw0: u32) -> u8 {
    (sw0 & SDPCM_SEQ_MASK) as u8
}

fn channel_of(sw0: u32) -> u8 {
    ((sw0 & SDPCM_CHANNEL_MASK) >> SDPCM_CHANNEL_SHIFT) as u8
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BcdcCtrlHeader {
    pub cmd: u32,
    pub len: u32,
    pub flags: u32,
    pub status: u32,
}

impl BcdcCtrlHeader {
    pub fn parse(buf: &[u8]) -> Result<Self> {
        if buf.len() < BCDC_CTRL_HDR_LEN {
            return Err("brcmf: short bcdc control header");
        }
        Ok(Self {
            cmd: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            len: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            flags: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            status: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        })
    }

    pub fn request(cmd: u32, len: u32, req_id: u16, set: bool) -> Self {
        Self {
            cmd,
            len,
            flags: (u32::from(req_id) << BCDC_DCMD_ID_SHIFT) | if set { BCDC_DCMD_SET } else { 0 },
            status: 0,
        }
    }

    pub fn encode(&self) -> [u8; BCDC_CTRL_HDR_LEN] {
        let mut out = [0u8; BCDC_CTRL_HDR_LEN];
        out[0..4].copy_from_slice(&self.cmd.to_le_bytes());
        out[4..8].copy_from_slice(&self.len.to_le_bytes());
        out[8..12].copy_from_slice(&self.flags.to_le_bytes());
        out[12..16].copy_from_slice(&self.status.to_le_bytes());
        out
    }

    pub fn req_id(&self) -> u16 {
        ((self.flags & BCDC_DCMD_ID_MASK) >> BCDC_DCMD_ID_SHIFT) as u16
    }

    pub fn is_set(&self) -> bool {
        self.flags & BCDC_DCMD_SET != 0
    }

    pub fn has_error(&self) -> bool {
        self.flags & BCDC_DCMD_ERROR != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BcdcDataHeader {
    pub flags: u8,
    pub priority: u8,
    pub flags2: u8,
    pub data_offset: u8,
}

impl BcdcDataHeader {
    pub fn parse(buf: &[u8]) -> Result<Self> {
        if buf.len() < BCDC_DATA_HDR_LEN {
            return Err("brcmf: short bcdc data header");
        }
        Ok(Self { flags: buf[0], priority: buf[1], flags2: buf[2], data_offset: buf[3] })
    }

    pub fn encode(&self) -> [u8; BCDC_DATA_HDR_LEN] {
        [self.flags, self.priority, self.flags2, self.data_offset]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RxPacket {
    Data(Vec<u8>),
    Event(Vec<u8>),
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrcmfConfig {
    pub ram_base: u32,
    pub ram_size: u32,
    pub cr4_wrap_base: u32,
    pub f2_window: u32,
    pub poll_limit: u32,
    pub poll_delay_us: u32,
    pub ctrl_poll_limit: u32,
}

impl Default for BrcmfConfig {
    fn default() -> Self {
        Self {
            ram_base: BCM43456_SOCRAM_BASE,
            ram_size: BCM43456_SOCRAM_SIZE,
            cr4_wrap_base: BCM43456_CR4_WRAP_BASE,
            f2_window: CHIPCOMMON_BASE,
            poll_limit: 1000,
            poll_delay_us: 1000,
            ctrl_poll_limit: 64,
        }
    }
}

/// Pack Broadcom NVRAM text into the length-tagged binary form used in SOCRAM.
pub fn pack_nvram(txt: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for line in txt.split(|&b| b == b'\n') {
        let end = line.iter().position(|&b| b == b'#').unwrap_or(line.len());
        let mut start = 0;
        let mut stop = end;
        while start < stop && is_ascii_ws(line[start]) {
            start += 1;
        }
        while stop > start && is_ascii_ws(line[stop - 1]) {
            stop -= 1;
        }
        if start == stop {
            continue;
        }
        let entry = &line[start..stop];
        if !entry.contains(&b'=') {
            continue;
        }
        out.extend_from_slice(entry);
        out.push(0);
    }
    let padded = (out.len() + 4) & !3;
    out.resize(padded, 0);
    let len_words = (padded / 4) as u32;
    let token = ((!len_words) << 16) | (len_words & 0xFFFF);
    out.extend_from_slice(&token.to_le_bytes());
    out
}

fn is_ascii_ws(b: u8) -> bool {
    b == b' ' || b == b'\t' || b == b'\r'
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BcmEventHeader {
    pub version: u16,
    pub flags: u16,
    pub event_type: u32,
    pub status: u32,
    pub reason: u32,
    pub auth_type: u32,
    pub data_len: u32,
    pub addr: [u8; 6],
    pub ifname: Vec<u8>,
    pub ifidx: u8,
    pub bsscfgidx: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EscanResult {
    pub sync_id: u16,
    pub bss_count: u16,
    pub entries: Vec<WifiScanEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrcmfBssInfo {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    pub rssi: i32,
    pub channel: u16,
    pub security: WifiSecurity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrcmfEvent {
    EscanResult(Vec<WifiScanEntry>),
    ScanComplete,
    Other { event_type: u32, status: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrcmfStatus {
    pub connected: bool,
    pub ssid: Vec<u8>,
    pub bssid: [u8; 6],
    pub rssi: i32,
    pub channel: u16,
}

fn get_le16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn get_le32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn get_be16(buf: &[u8], off: usize) -> u16 {
    u16::from_be_bytes([buf[off], buf[off + 1]])
}

fn get_be32(buf: &[u8], off: usize) -> u32 {
    u32::from_be_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

/// Parse one Broadcom firmware event frame: accepts both real BCM43455
/// frames (`[optional BCDC] + [14B 0x886C eth] + 10B bcmeth_hdr(OUI 00:10:18
/// at offset 5) + 48B big-endian wl_event_msg_t + payload`) and the compact
/// little-endian test format.
pub fn parse_bcm_event(payload: &[u8]) -> Result<(BcmEventHeader, Vec<u8>)> {
    parse_bcm_event_packet(payload)?.ok_or("brcmf: short event header")
}

/// Like [`parse_bcm_event`], but a short packet (firmware sends frames that
/// Linux's brcmfmac silently drops before the full event header) returns
/// `Ok(None)` instead of an error.
fn parse_bcm_event_packet(payload: &[u8]) -> Result<Option<(BcmEventHeader, Vec<u8>)>> {
    // BCDC data header (4 bytes) + data_offset words, as pulled by Linux's
    // brcmf_proto_bcdc_hdrpull.  The compact test format starts with a
    // little-endian version (1 or 2) so its high nibble never matches.
    let after_bcdc = if payload.len() >= BCDC_DATA_HDR_LEN
        && (payload[0] & BCDC_FLAG_VER_MASK) == BCDC_DATA_FLAGS
    {
        let skip = BCDC_DATA_HDR_LEN + usize::from(payload[3]) * 4;
        if payload.len() < skip {
            return Ok(None);
        }
        &payload[skip..]
    } else {
        payload
    };
    let body =
        if after_bcdc.len() >= ETH_HDR_LEN && after_bcdc[12] == 0x88 && after_bcdc[13] == 0x6C {
            &after_bcdc[ETH_HDR_LEN..]
        } else {
            after_bcdc
        };
    // Real Broadcom firmware prepends a 10-byte bcmeth_hdr before the
    // big-endian wl_event_msg_t: subtype(2) + length(2) + version(1) +
    // oui(3 = 00:10:18 at offsets 5..8) + usr_subtype(2).
    let (buf, big_endian) = if body.len() >= 10 + BCM_EVENT_HDR_LEN
        && body[5] == 0x00
        && body[6] == 0x10
        && body[7] == 0x18
    {
        (&body[10..], true)
    } else {
        (body, false)
    };
    if buf.len() < BCM_EVENT_HDR_LEN {
        return Ok(None);
    }
    let (version, flags, event_type, status, reason, auth_type, data_len) = if big_endian {
        (
            get_be16(buf, 0),
            get_be16(buf, 2),
            get_be32(buf, 4),
            get_be32(buf, 8),
            get_be32(buf, 12),
            get_be32(buf, 16),
            get_be32(buf, 20),
        )
    } else {
        (
            get_le16(buf, 0),
            get_le16(buf, 2),
            get_le32(buf, 4),
            get_le32(buf, 8),
            get_le32(buf, 12),
            get_le32(buf, 16),
            get_le32(buf, 20),
        )
    };
    let mut addr = [0u8; 6];
    addr.copy_from_slice(&buf[24..30]);
    let ifname_raw = &buf[30..46];
    let name_end = ifname_raw.iter().position(|&b| b == 0).unwrap_or(ifname_raw.len());
    let ifname = ifname_raw[..name_end].to_vec();
    let ifidx = buf[46];
    let bsscfgidx = buf[47];
    let dlen = data_len as usize;
    let end = BCM_EVENT_HDR_LEN.checked_add(dlen).ok_or("brcmf: event data overflow")?;
    if end > buf.len() {
        return Err("brcmf: short event data");
    }
    let data = buf[BCM_EVENT_HDR_LEN..end].to_vec();
    Ok(Some((
        BcmEventHeader {
            version,
            flags,
            event_type,
            status,
            reason,
            auth_type,
            data_len,
            addr,
            ifname,
            ifidx,
            bsscfgidx,
        },
        data,
    )))
}

fn rsn_security(body: &[u8]) -> Option<WifiSecurity> {
    if body.len() < 2 {
        return None;
    }
    let mut pos = 2usize;
    if body.len() < pos + 4 {
        return None;
    }
    pos += 4; // group cipher suite
    if body.len() < pos + 2 {
        return None;
    }
    let pairwise = get_le16(body, pos) as usize;
    pos += 2;
    if pairwise > 32 || body.len() < pos + pairwise * 4 + 2 {
        return None;
    }
    pos += pairwise * 4;
    let akm_count = get_le16(body, pos) as usize;
    pos += 2;
    let mut has_sae = false;
    let mut has_psk = false;
    for _ in 0..akm_count {
        if body.len() < pos + 4 {
            break;
        }
        let suite = &body[pos..pos + 4];
        pos += 4;
        if suite[0] == 0x00 && suite[1] == 0x0F && suite[2] == 0xAC {
            match suite[3] {
                2 | 4 | 6 => has_psk = true,
                8 | 9 => has_sae = true,
                _ => {}
            }
        }
    }
    if has_sae && !has_psk {
        Some(WifiSecurity::Wpa3)
    } else {
        Some(WifiSecurity::Wpa2)
    }
}

fn security_from_bss(capability: u16, ies: &[u8]) -> WifiSecurity {
    let mut security =
        if capability & CAPABILITY_PRIVACY != 0 { WifiSecurity::Wpa2 } else { WifiSecurity::Open };
    let mut pos = 0usize;
    while pos + 2 <= ies.len() {
        let id = ies[pos];
        let len = ies[pos + 1] as usize;
        let start = pos + 2;
        let Some(end) = start.checked_add(len) else { break };
        if end > ies.len() {
            break;
        }
        let body = &ies[start..end];
        if id == 48 {
            if let Some(sec) = rsn_security(body) {
                security = sec;
            }
        } else if id == 221
            && body.len() >= 4
            && body[0] == 0x00
            && body[1] == 0x50
            && body[2] == 0xF2
            && body[3] == 0x01
        {
            security = WifiSecurity::Wpa2;
        }
        pos = end;
    }
    security
}

/// Parse one Broadcom BSS info record: supports both real firmware
/// `brcmf_bss_info_le` (`version == 109`, 124+ byte header with `ie_offset` /
/// `ie_length`) and the compact 64-byte fixture layout used in unit tests.
pub fn parse_bss_info_le(record: &[u8]) -> Result<BrcmfBssInfo> {
    const BRCMF_BSS_INFO_VERSION: u32 = 109;
    const BSS_INFO_V109_MIN_LEN: usize = 124;

    if record.len() < BSS_INFO_HDR_LEN {
        return Err("brcmf: short bss info");
    }
    let version = get_le32(record, 0);
    let length = get_le32(record, 4) as usize;
    if length < BSS_INFO_HDR_LEN || length > record.len() {
        return Err("brcmf: bad bss info length");
    }
    let mut bssid = [0u8; 6];
    bssid.copy_from_slice(&record[8..14]);
    let capability = get_le16(record, 16);
    let ssid_len = record[18] as usize;
    if ssid_len > SSID_MAX_LEN {
        return Err("brcmf: bad bss ssid length");
    }
    let ssid = record[19..19 + ssid_len].to_vec();
    let (channel, rssi, ies) = if version == BRCMF_BSS_INFO_VERSION
        && length >= BSS_INFO_V109_MIN_LEN
    {
        let chanspec = get_le16(record, 72);
        let ctl_ch = u16::from(record[88]);
        let ch = if ctl_ch != 0 { ctl_ch } else { chanspec & 0xFF };
        let rssi = i32::from(i16::from_le_bytes([record[78], record[79]]));
        let ie_off = usize::from(get_le16(record, 116));
        let ie_len = get_le32(record, 120) as usize;
        let ies = if ie_off >= BSS_INFO_V109_MIN_LEN && ie_off <= length {
            let ie_end = ie_off.saturating_add(ie_len).min(length);
            &record[ie_off..ie_end]
        } else {
            &[]
        };
        (ch, rssi, ies)
    } else {
        let chanspec = get_le32(record, 56);
        let mut ch = (chanspec & 0xFF) as u16;
        if ch == 0 {
            ch = (chanspec & 0x3FF) as u16;
        }
        let rssi = i32::from(record[60] as i8);
        let ies = if length > BSS_INFO_HDR_LEN { &record[BSS_INFO_HDR_LEN..length] } else { &[] };
        (ch, rssi, ies)
    };
    let security = security_from_bss(capability, ies);
    Ok(BrcmfBssInfo { bssid, ssid, rssi, channel, security })
}

/// Parse a Broadcom `escan` result payload: 12-byte result header followed
/// by bss_count length-prefixed BSS info records.
pub fn parse_escan_result(data: &[u8]) -> Result<EscanResult> {
    if data.len() < ESCAN_RESULT_HDR_LEN {
        return Err("brcmf: short escan result");
    }
    let buflen = get_le32(data, 0) as usize;
    let sync_id = get_le16(data, 8);
    let bss_count = get_le16(data, 10);
    if buflen < ESCAN_RESULT_HDR_LEN || buflen > data.len() {
        return Err("brcmf: bad escan result length");
    }
    let mut pos = ESCAN_RESULT_HDR_LEN;
    let mut entries = Vec::with_capacity(bss_count as usize);
    for _ in 0..bss_count {
        if pos + 8 > buflen {
            return Err("brcmf: truncated bss info");
        }
        let blen = get_le32(data, pos + 4) as usize;
        if blen < BSS_INFO_HDR_LEN || pos.checked_add(blen).is_none_or(|end| end > buflen) {
            return Err("brcmf: bad bss record length");
        }
        let bss = parse_bss_info_le(&data[pos..pos + blen])?;
        entries.push(WifiScanEntry {
            essid: bss.ssid,
            bssid: bss.bssid,
            rssi: bss.rssi,
            channel: bss.channel,
            security: bss.security,
        });
        pos += (blen + 3) & !3;
    }
    Ok(EscanResult { sync_id, bss_count, entries })
}

fn classify_event(hdr: &BcmEventHeader, data: &[u8]) -> Result<BrcmfEvent> {
    match hdr.event_type {
        BRCMF_E_ESCAN_RESULT => {
            if hdr.status == BRCMF_E_STATUS_SUCCESS && data.len() < ESCAN_RESULT_HDR_LEN {
                return Ok(BrcmfEvent::ScanComplete);
            }
            if data.len() >= ESCAN_RESULT_HDR_LEN {
                let escan = parse_escan_result(data)?;
                if hdr.status == BRCMF_E_STATUS_SUCCESS && escan.entries.is_empty() {
                    return Ok(BrcmfEvent::ScanComplete);
                }
                return Ok(BrcmfEvent::EscanResult(escan.entries));
            }
            Ok(BrcmfEvent::ScanComplete)
        }
        BRCMF_E_SCAN_COMPLETE | BRCMF_E_SCAN_COMPLETE_V2 => Ok(BrcmfEvent::ScanComplete),
        _ => Ok(BrcmfEvent::Other { event_type: hdr.event_type, status: hdr.status }),
    }
}

/// Parse one event payload into its high-level event.
pub fn parse_event_payload(payload: &[u8]) -> Result<BrcmfEvent> {
    let (hdr, data) = parse_bcm_event(payload)?;
    classify_event(&hdr, &data)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wpa2Phase {
    WaitMsg1,
    WaitMsg3,
    Installed,
}

struct Wpa2Session {
    ssid: Vec<u8>,
    pmk: [u8; 32],
    spa: [u8; 6],
    snonce: [u8; 32],
    supplicant: Option<Wpa2Supplicant>,
    aa: Option<[u8; 6]>,
    phase: Wpa2Phase,
}

fn build_eapol_ethernet(dst: [u8; 6], src: [u8; 6], eapol: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ETH_HDR_LEN + eapol.len());
    out.extend_from_slice(&dst);
    out.extend_from_slice(&src);
    out.extend_from_slice(&wpa2::ETHERTYPE_EAPOL.to_be_bytes());
    out.extend_from_slice(eapol);
    out
}

pub struct Brcmf<B: SdioBus> {
    bus: B,
    cfg: BrcmfConfig,
    sbwin: Option<u32>,
    chip_id: Option<u32>,
    nvram_addr: Option<u32>,
    tx_seq: u8,
    tx_max: u8,
    flow_ctrl: u8,
    req_id: u16,
    pending: VecDeque<RxPacket>,
    scan_results: Vec<WifiScanEntry>,
    scan_complete: bool,
    wpa: Option<Wpa2Session>,
    fwsup_active: bool,
    fwsup_ssid: Vec<u8>,
    link_up: bool,
    psk_keyed: bool,
    assoc_error: Option<&'static str>,
    last_event: Option<(u32, u32, u32, u16)>,
    connected: bool,
    associating: bool,
    open_assoc: bool,
    ssid_set_ok: bool,
    assoc_ssid: Vec<u8>,
    link_lost_pending: bool,
    link_change_pending: Option<bool>,
    assoc_generation: u64,
    bssid: Option<[u8; 6]>,
    link_rssi: i32,
    link_channel: u16,
}

pub type Brcmfmac<B> = Brcmf<B>;

impl<B: SdioBus> Brcmf<B> {
    pub fn new(bus: B) -> Self {
        Self::with_config(bus, BrcmfConfig::default())
    }

    pub fn with_config(bus: B, cfg: BrcmfConfig) -> Self {
        Self {
            bus,
            cfg,
            sbwin: None,
            chip_id: None,
            nvram_addr: None,
            tx_seq: 0,
            tx_max: 0,
            flow_ctrl: 0,
            req_id: 0,
            pending: VecDeque::new(),
            scan_results: Vec::new(),
            scan_complete: false,
            wpa: None,
            fwsup_active: false,
            fwsup_ssid: Vec::new(),
            link_up: false,
            psk_keyed: false,
            assoc_error: None,
            last_event: None,
            connected: false,
            associating: false,
            open_assoc: false,
            ssid_set_ok: false,
            assoc_ssid: Vec::new(),
            link_lost_pending: false,
            link_change_pending: None,
            assoc_generation: 0,
            bssid: None,
            link_rssi: 0,
            link_channel: 0,
        }
    }

    pub fn bus(&self) -> &B {
        &self.bus
    }

    pub fn bus_mut(&mut self) -> &mut B {
        &mut self.bus
    }

    pub fn config(&self) -> BrcmfConfig {
        self.cfg
    }

    pub fn chip_id(&self) -> Option<u32> {
        self.chip_id
    }

    pub fn nvram_address(&self) -> Option<u32> {
        self.nvram_addr
    }

    pub fn current_backplane_window(&self) -> Option<u32> {
        self.sbwin
    }

    pub fn tx_seq(&self) -> u8 {
        self.tx_seq
    }

    pub fn tx_max(&self) -> u8 {
        self.tx_max
    }

    pub fn flow_ctrl(&self) -> u8 {
        self.flow_ctrl
    }

    pub fn pending_rx(&self) -> usize {
        self.pending.len()
    }

    pub fn tx_credits(&self) -> u8 {
        let diff = self.tx_max.wrapping_sub(self.tx_seq);
        if diff > 0x7F { 0 } else { diff }
    }

    pub fn link_up(&self) -> bool {
        self.link_up
    }

    pub fn association_generation(&self) -> u64 {
        self.assoc_generation
    }

    /// Consume a one-shot unexpected established-link loss signal.
    pub fn take_link_lost(&mut self) -> bool {
        core::mem::take(&mut self.link_lost_pending)
    }

    /// Consume the last established-link transition (Some(true) = up,
    /// Some(false) = down).
    pub fn take_link_change(&mut self) -> Option<bool> {
        self.link_change_pending.take()
    }

    fn clear_association_state(&mut self) {
        self.connected = false;
        self.associating = false;
        self.open_assoc = false;
        self.ssid_set_ok = false;
        self.link_up = false;
        self.psk_keyed = false;
        self.wpa = None;
        self.fwsup_active = false;
        self.fwsup_ssid.clear();
        self.assoc_ssid.clear();
        self.bssid = None;
        self.link_rssi = 0;
        self.link_channel = 0;
    }

    fn mark_established(&mut self) {
        let was_connected = self.connected;
        self.connected = true;
        self.associating = false;
        self.open_assoc = false;
        self.ssid_set_ok = false;
        self.assoc_error = None;
        if !was_connected {
            self.assoc_generation = self.assoc_generation.wrapping_add(1);
            self.link_change_pending = Some(true);
        }
    }

    fn handle_link_down(&mut self) {
        let was_connected = self.connected;
        self.link_up = false;
        if was_connected {
            self.clear_association_state();
            self.link_lost_pending = true;
            self.link_change_pending = Some(false);
            self.assoc_generation = self.assoc_generation.wrapping_add(1);
            return;
        }
        // Not an established association: either an explicit association
        // attempt (temporary link-down consumed without reporting loss) or
        // stale state while disconnected.
        self.bssid = None;
        self.link_rssi = 0;
        self.link_channel = 0;
        if !self.associating {
            self.psk_keyed = false;
            self.ssid_set_ok = false;
            self.open_assoc = false;
        }
    }

    fn poll_cmd52(
        &mut self,
        func: u8,
        addr: u32,
        mask: u8,
        expect: u8,
        err: &'static str,
    ) -> Result<u8> {
        let limit = self.cfg.poll_limit;
        let delay = self.cfg.poll_delay_us;
        for _ in 0..limit {
            let val = self.bus.cmd52_read(func, addr)?;
            if val & mask == expect {
                return Ok(val);
            }
            self.bus.delay_us(delay);
        }
        Err(err)
    }

    fn poll_backplane(
        &mut self,
        addr: u32,
        mask: u32,
        expect: u32,
        err: &'static str,
    ) -> Result<()> {
        let limit = self.cfg.poll_limit;
        let delay = self.cfg.poll_delay_us;
        for _ in 0..limit {
            let val = self.backplane_read32(addr)?;
            if val & mask == expect {
                return Ok(());
            }
            self.bus.delay_us(delay);
        }
        Err(err)
    }

    pub fn init_sdio(&mut self) -> Result<()> {
        let ioex = self.bus.cmd52_read(SDIO_FUNC0, CCCR_IOEX)?;
        self.bus.cmd52_write(SDIO_FUNC0, CCCR_IOEX, ioex | IOEX_FUNC1)?;
        self.poll_cmd52(
            SDIO_FUNC0,
            CCCR_IORX,
            IORX_FUNC1,
            IORX_FUNC1,
            "brcmf: func1 ready timeout",
        )?;
        let _ = self.bus.cmd52_read(SDIO_FUNC0, CCCR_INTX)?;
        let ifc = self.bus.cmd52_read(SDIO_FUNC0, CCCR_BUS_IF_CTRL)?;
        // Set 4-bit bus width and CD_DISABLE (0x80) to disconnect DAT3 card-detect pull-up.
        self.bus.cmd52_write(SDIO_FUNC0, CCCR_BUS_IF_CTRL, ifc | BUS_IF_CTRL_4BIT | 0x80)?;
        let hs = self.bus.cmd52_read(SDIO_FUNC0, CCCR_HIGH_SPEED)?;
        self.bus.cmd52_write(SDIO_FUNC0, CCCR_HIGH_SPEED, hs | HIGH_SPEED_ENABLE)?;
        self.write_block_size(
            FBR_FUNC1_BLOCK_SIZE_LO,
            FBR_FUNC1_BLOCK_SIZE_HI,
            SDIO_F1_BLOCK_SIZE,
        )?;
        self.write_block_size(
            FBR_FUNC2_BLOCK_SIZE_LO,
            FBR_FUNC2_BLOCK_SIZE_HI,
            SDIO_F2_BLOCK_SIZE,
        )?;
        self.enable_alp_clock()
    }

    fn write_block_size(&mut self, lo: u32, hi: u32, size: u16) -> Result<()> {
        self.bus.cmd52_write(SDIO_FUNC0, lo, (size & 0xFF) as u8)?;
        self.bus.cmd52_write(SDIO_FUNC0, hi, (size >> 8) as u8)?;
        Ok(())
    }

    /// Enable the ALP backplane clock (sufficient for chip probe and firmware upload).
    pub fn enable_alp_clock(&mut self) -> Result<()> {
        self.bus.cmd52_write(
            SDIO_FUNC1,
            SBSDIO_FUNC1_CHIPCLKCSR,
            SBSDIO_FORCE_HW_CLKREQ_OFF | SBSDIO_ALP_AVAIL_REQ,
        )?;
        self.poll_cmd52(
            SDIO_FUNC1,
            SBSDIO_FUNC1_CHIPCLKCSR,
            SBSDIO_ALP_AVAIL,
            SBSDIO_ALP_AVAIL,
            "brcmf: ALP clock timeout",
        )?;
        // Switch the backplane clock mux onto ALP so Func 1 CMD53 backplane reads complete.
        self.bus.cmd52_write(
            SDIO_FUNC1,
            SBSDIO_FUNC1_CHIPCLKCSR,
            SBSDIO_FORCE_HW_CLKREQ_OFF | SBSDIO_ALP_AVAIL_REQ | SBSDIO_FORCE_ALP,
        )?;
        Ok(())
    }

    /// Request the High-Throughput backplane clock (available once CR4 firmware runs).
    pub fn enable_ht_clock(&mut self) -> Result<()> {
        self.bus.cmd52_write(SDIO_FUNC1, SBSDIO_FUNC1_CHIPCLKCSR, SBSDIO_HT_AVAIL_REQ)?;
        self.poll_cmd52(
            SDIO_FUNC1,
            SBSDIO_FUNC1_CHIPCLKCSR,
            SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL,
            SBSDIO_ALP_AVAIL | SBSDIO_HT_AVAIL,
            "brcmf: HT clock timeout",
        )?;
        Ok(())
    }

    pub fn enable_backplane_clock(&mut self) -> Result<()> {
        self.enable_alp_clock()?;
        self.enable_ht_clock()
    }

    pub fn set_backplane_window(&mut self, addr: u32) -> Result<()> {
        let base = addr & SBSDIO_SBWINDOW_MASK;
        if self.sbwin == Some(base) {
            return Ok(());
        }
        let v = base >> 8;
        self.bus.cmd52_write(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRLOW, (v & 0xFF) as u8)?;
        self.bus.cmd52_write(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRMID, ((v >> 8) & 0xFF) as u8)?;
        self.bus.cmd52_write(SDIO_FUNC1, SBSDIO_FUNC1_SBADDRHIGH, ((v >> 16) & 0xFF) as u8)?;
        self.sbwin = Some(base);
        Ok(())
    }

    pub fn backplane_read32(&mut self, addr: u32) -> Result<u32> {
        self.set_backplane_window(addr)?;
        let off = (addr & SBSDIO_SB_OFT_ADDR_MASK) | SBSDIO_SB_ACCESS_2_4B_FLAG;
        let mut buf = [0u8; 4];
        self.bus.cmd53_read(SDIO_FUNC1, off, true, false, &mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    pub fn backplane_write32(&mut self, addr: u32, val: u32) -> Result<()> {
        self.set_backplane_window(addr)?;
        let off = (addr & SBSDIO_SB_OFT_ADDR_MASK) | SBSDIO_SB_ACCESS_2_4B_FLAG;
        self.bus.cmd53_write(SDIO_FUNC1, off, true, false, &val.to_le_bytes())
    }

    pub fn backplane_read(&mut self, mut addr: u32, buf: &mut [u8]) -> Result<()> {
        let mut done = 0;
        while done < buf.len() {
            self.set_backplane_window(addr)?;
            let in_win = addr & SBSDIO_SB_OFT_ADDR_MASK;
            let room = (SBSDIO_SB_WINDOW_SIZE - in_win) as usize;
            let n = (buf.len() - done).min(room);
            let off = in_win | SBSDIO_SB_ACCESS_2_4B_FLAG;
            self.bus.cmd53_read(SDIO_FUNC1, off, true, false, &mut buf[done..done + n])?;
            done += n;
            addr = addr.wrapping_add(n as u32);
        }
        Ok(())
    }

    pub fn backplane_write(&mut self, mut addr: u32, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            self.set_backplane_window(addr)?;
            let in_win = addr & SBSDIO_SB_OFT_ADDR_MASK;
            let room = (SBSDIO_SB_WINDOW_SIZE - in_win) as usize;
            let n = data.len().min(room);
            let off = in_win | SBSDIO_SB_ACCESS_2_4B_FLAG;
            self.bus.cmd53_write(SDIO_FUNC1, off, true, false, &data[..n])?;
            addr = addr.wrapping_add(n as u32);
            data = &data[n..];
        }
        Ok(())
    }

    pub fn probe_chip(&mut self) -> Result<u32> {
        let id = self.backplane_read32(CHIPCOMMON_CHIPID)?;
        if id & CHIP_ID_MASK != BCM43456_CHIP_ID {
            return Err("brcmf: unsupported chip id");
        }
        self.chip_id = Some(id);
        if let Ok(Some(wrap)) = self.discover_cr4_wrap() {
            self.cfg.cr4_wrap_base = wrap;
        }
        Ok(id)
    }

    pub fn cr4_wrap_base(&self) -> u32 {
        self.cfg.cr4_wrap_base
    }

    /// Walk the BCMA EROM pointed to by `CHIPCOMMON_EROMPTR` to locate the
    /// ARM CR4 (`0x83E`) slave wrapper base address on real silicon.
    pub fn discover_cr4_wrap(&mut self) -> Result<Option<u32>> {
        let erom_base = self.backplane_read32(CHIPCOMMON_EROMPTR)?;
        if erom_base < 0x1800_0000 || erom_base >= 0x1820_0000 || (erom_base & 3) != 0 {
            return Ok(None);
        }
        let mut ptr = erom_base;
        let mut cur_core: Option<u16> = None;
        for _ in 0..256 {
            let word = self.backplane_read32(ptr)?;
            ptr = ptr.wrapping_add(4);
            if word == 0xF || (word & 0x3) == 0 {
                break;
            }
            let tag = word & 0x7;
            if tag == 0x1 {
                // Component Identifier A (CI_A): core id in bits [19:8].
                let core_id = ((word >> 8) & 0xFFF) as u16;
                cur_core = Some(core_id);
                // Skip CI_B.
                let _ = self.backplane_read32(ptr)?;
                ptr = ptr.wrapping_add(4);
            } else if tag == 0x5 {
                // Address descriptor: type in bits [3:2] (2 = slave wrapper), 64-bit in bit 4,
                // size type in bits [7:6] (3 = extra size word).
                let addr_type = (word >> 2) & 0x3;
                let is_64 = (word & (1 << 4)) != 0;
                let size_type = (word >> 6) & 0x3;
                let base = word & 0xFFFF_F000;
                if is_64 {
                    ptr = ptr.wrapping_add(4);
                }
                if size_type == 3 {
                    let sz = self.backplane_read32(ptr)?;
                    ptr = ptr.wrapping_add(4);
                    if (sz & (1 << 4)) != 0 {
                        ptr = ptr.wrapping_add(4);
                    }
                }
                if cur_core == Some(BCMA_CORE_ARM_CR4) && addr_type == 2 && base != 0 {
                    return Ok(Some(base));
                }
            }
        }
        Ok(None)
    }

    /// Halt ARM CR4 in reset before uploading firmware into TCMA/SOCRAM.
    pub fn halt_cr4(&mut self) -> Result<()> {
        let wrap = self.cfg.cr4_wrap_base;
        let ioctl = wrap + BCMA_IOCTL;
        let reset_ctl = wrap + BCMA_RESET_CTL;
        self.backplane_write32(ioctl, ARMCR4_BCMA_IOCTL_CPUHALT | BCMA_IOCTL_FGC | BCMA_IOCTL_CLK)?;
        self.backplane_write32(reset_ctl, BCMA_RESET_CTL_RESET)?;
        self.bus.delay_us(10);
        self.poll_backplane(
            reset_ctl,
            BCMA_RESET_CTL_RESET,
            BCMA_RESET_CTL_RESET,
            "brcmf: cr4 halt timeout",
        )?;
        self.backplane_write32(reset_ctl, 0)?;
        self.bus.delay_us(10);
        self.poll_backplane(reset_ctl, BCMA_RESET_CTL_RESET, 0, "brcmf: cr4 halt release timeout")?;
        self.backplane_write32(ioctl, ARMCR4_BCMA_IOCTL_CPUHALT | BCMA_IOCTL_CLK)?;
        Ok(())
    }

    pub fn upload_firmware(&mut self, fw: &[u8], nvram_txt: &[u8]) -> Result<u32> {
        if fw.len() < 4 {
            return Err("brcmf: firmware too short");
        }
        let rstvec = u32::from_le_bytes([fw[0], fw[1], fw[2], fw[3]]);
        let nvram = pack_nvram(nvram_txt);
        let total = fw.len().checked_add(nvram.len()).ok_or("brcmf: firmware too large")?;
        if total > self.cfg.ram_size as usize {
            return Err("brcmf: firmware exceeds ram");
        }
        let ram_base = self.cfg.ram_base;
        let nvram_addr = ram_base + self.cfg.ram_size - nvram.len() as u32;
        self.backplane_write(ram_base, fw)?;
        self.backplane_write(nvram_addr, &nvram)?;
        self.nvram_addr = Some(nvram_addr);
        Ok(rstvec)
    }

    pub fn release_cr4(&mut self, rstvec: u32) -> Result<()> {
        if rstvec != 0 {
            self.backplane_write32(0, rstvec)?;
        }
        let wrap = self.cfg.cr4_wrap_base;
        let ioctl = wrap + BCMA_IOCTL;
        let reset_ctl = wrap + BCMA_RESET_CTL;
        self.backplane_write32(ioctl, ARMCR4_BCMA_IOCTL_CPUHALT | BCMA_IOCTL_FGC | BCMA_IOCTL_CLK)?;
        self.backplane_write32(reset_ctl, BCMA_RESET_CTL_RESET)?;
        self.bus.delay_us(10);
        self.poll_backplane(
            reset_ctl,
            BCMA_RESET_CTL_RESET,
            BCMA_RESET_CTL_RESET,
            "brcmf: cr4 reset timeout",
        )?;
        self.backplane_write32(ioctl, BCMA_IOCTL_FGC | BCMA_IOCTL_CLK)?;
        self.backplane_write32(reset_ctl, 0)?;
        self.bus.delay_us(10);
        self.poll_backplane(reset_ctl, BCMA_RESET_CTL_RESET, 0, "brcmf: cr4 release timeout")?;
        self.backplane_write32(ioctl, BCMA_IOCTL_CLK)?;
        Ok(())
    }

    pub fn wait_f2_ready(&mut self) -> Result<()> {
        let ioex = self.bus.cmd52_read(SDIO_FUNC0, CCCR_IOEX)?;
        self.bus.cmd52_write(SDIO_FUNC0, CCCR_IOEX, ioex | IOEX_FUNC1 | IOEX_FUNC2)?;
        self.poll_cmd52(SDIO_FUNC0, CCCR_IORX, F2_READY, F2_READY, "brcmf: F2 ready timeout")?;
        Ok(())
    }

    pub fn boot(&mut self, fw: &[u8], nvram_txt: &[u8]) -> Result<()> {
        self.init_sdio()?;
        self.probe_chip()?;
        let rstvec = self.upload_firmware(fw, nvram_txt)?;
        self.release_cr4(rstvec)?;
        let _ = self.enable_ht_clock();
        self.wait_f2_ready()
    }

    pub fn enable_sdio_irq(&mut self) -> Result<()> {
        let cur = self.bus.cmd52_read(SDIO_FUNC0, CCCR_INTX)?;
        self.bus.cmd52_write(
            SDIO_FUNC0,
            CCCR_INTX,
            cur | INTX_IENM | INTX_IEN1 | INTX_IEN2,
        )
    }

    fn f2_write(&mut self, data: &[u8]) -> Result<()> {
        self.set_backplane_window(self.cfg.f2_window)?;
        self.bus.cmd53_write(SDIO_FUNC2, F2_FIFO_ADDR, false, false, data)
    }

    fn f2_read(&mut self, buf: &mut [u8]) -> Result<()> {
        self.set_backplane_window(self.cfg.f2_window)?;
        self.bus.cmd53_read(SDIO_FUNC2, F2_FIFO_ADDR, false, false, buf)
    }

    fn read_sdpcm_frame(&mut self) -> Result<Option<(SdpcmHeader, Vec<u8>)>> {
        let mut head = [0u8; SDPCM_RX_FIRST_READ];
        self.f2_read(&mut head)?;
        if head[0] == 0 && head[1] == 0 && head[2] == 0 && head[3] == 0 {
            return Ok(None);
        }
        let hdr = SdpcmHeader::parse(&head[..SDPCM_HDR_LEN])?;
        let total = usize::from(hdr.len);
        if total > SDPCM_MAX_FRAME {
            return Err("brcmf: rx frame too large");
        }
        let mut frame = vec![0u8; total];
        let first = total.min(SDPCM_RX_FIRST_READ);
        frame[..first].copy_from_slice(&head[..first]);
        if total > SDPCM_RX_FIRST_READ {
            let rem = total - SDPCM_RX_FIRST_READ;
            let read_rem = (rem + 3) & !3;
            let mut tail = vec![0u8; read_rem];
            self.f2_read(&mut tail)?;
            frame[SDPCM_RX_FIRST_READ..].copy_from_slice(&tail[..rem]);
        }
        self.flow_ctrl = hdr.flow_ctrl;
        self.tx_max = hdr.max_seq;
        let payload = frame[usize::from(hdr.data_off)..].to_vec();
        Ok(Some((hdr, payload)))
    }

    fn demux_frame(&mut self, hdr: &SdpcmHeader, payload: Vec<u8>) -> Result<RxPacket> {
        match hdr.channel {
            SDPCM_EVENT_CHANNEL => Ok(RxPacket::Event(payload)),
            SDPCM_DATA_CHANNEL => {
                let bcdc = BcdcDataHeader::parse(&payload)?;
                if bcdc.flags & BCDC_FLAG_VER_MASK != BCDC_DATA_FLAGS {
                    return Err("brcmf: bad bcdc data flags");
                }
                let skip = BCDC_DATA_HDR_LEN + usize::from(bcdc.data_offset) * 4;
                if payload.len() < skip {
                    return Err("brcmf: short bcdc data frame");
                }
                let eth = &payload[skip..];
                if eth.is_empty() {
                    return Ok(RxPacket::None);
                }
                if eth.len() >= ETH_HDR_LEN
                    && u16::from_be_bytes([eth[12], eth[13]]) == ETH_TYPE_BRCM_EVENT
                {
                    return Ok(RxPacket::Event(eth[ETH_HDR_LEN..].to_vec()));
                }
                Ok(RxPacket::Data(eth.to_vec()))
            }
            SDPCM_CONTROL_CHANNEL => Err("brcmf: unexpected control frame"),
            _ => Err("brcmf: unknown sdpcm channel"),
        }
    }

    fn transmit_sdpcm(&mut self, channel: u8, payload: &[u8]) -> Result<()> {
        let total = SDPCM_HDR_LEN + payload.len();
        if total > SDPCM_MAX_FRAME || total > usize::from(u16::MAX) {
            return Err("brcmf: tx frame too large");
        }
        let hdr = SdpcmHeader {
            len: total as u16,
            seq: self.tx_seq,
            channel,
            next_len: 0,
            data_off: SDPCM_HDR_LEN as u8,
            flow_ctrl: 0,
            max_seq: 0,
        };
        let mut frame = Vec::with_capacity(total);
        frame.extend_from_slice(&hdr.encode());
        frame.extend_from_slice(payload);
        self.f2_write(&frame)?;
        self.tx_seq = self.tx_seq.wrapping_add(1);
        Ok(())
    }

    fn wait_control_reply(&mut self, req_id: u16) -> Result<Vec<u8>> {
        let limit = self.cfg.ctrl_poll_limit;
        let delay = self.cfg.poll_delay_us;
        for _ in 0..limit {
            let Some((hdr, payload)) = self.read_sdpcm_frame()? else {
                self.bus.delay_us(delay);
                continue;
            };
            if hdr.channel == SDPCM_CONTROL_CHANNEL {
                let ctrl = BcdcCtrlHeader::parse(&payload)?;
                if ctrl.req_id() != req_id {
                    continue;
                }
                if ctrl.has_error() || ctrl.status != 0 {
                    return Err("brcmf: control command failed");
                }
                let mut out = payload[BCDC_CTRL_HDR_LEN..].to_vec();
                let dlen = ctrl.len as usize;
                if dlen != 0 && dlen < out.len() {
                    out.truncate(dlen);
                }
                return Ok(out);
            }
            let pkt = self.demux_frame(&hdr, payload)?;
            if pkt != RxPacket::None {
                self.pending.push_back(pkt);
            }
        }
        Err("brcmf: control response timeout")
    }

    fn bcdc_control(&mut self, cmd: u32, set: bool, data: &[u8]) -> Result<Vec<u8>> {
        if data.len() > usize::from(u16::MAX) {
            return Err("brcmf: control payload too large");
        }
        self.req_id = self.req_id.wrapping_add(1);
        if self.req_id == 0 {
            self.req_id = 1;
        }
        let req_id = self.req_id;
        let hdr = BcdcCtrlHeader::request(cmd, data.len() as u32, req_id, set);
        let mut payload = Vec::with_capacity(BCDC_CTRL_HDR_LEN + data.len());
        payload.extend_from_slice(&hdr.encode());
        payload.extend_from_slice(data);
        self.transmit_sdpcm(SDPCM_CONTROL_CHANNEL, &payload)?;
        self.wait_control_reply(req_id)
    }

    fn iovar_set(&mut self, name: &str, value: &[u8]) -> Result<()> {
        let mut payload = Vec::with_capacity(name.len() + 1 + value.len());
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        payload.extend_from_slice(value);
        self.bcdc_control(BRCMF_C_SET_VAR, true, &payload)?;
        Ok(())
    }

    fn iovar_get(&mut self, name: &str, out_len: usize) -> Result<Vec<u8>> {
        let mut payload = Vec::with_capacity(name.len() + 1 + out_len);
        payload.extend_from_slice(name.as_bytes());
        payload.push(0);
        payload.resize(payload.len() + out_len, 0);
        let data = self.bcdc_control(BRCMF_C_GET_VAR, false, &payload)?;
        if data.len() < out_len {
            return Err("brcmf: short iovar response");
        }
        Ok(data[..out_len].to_vec())
    }

    fn cmd_u32(&mut self, cmd: u32, val: u32) -> Result<()> {
        self.bcdc_control(cmd, true, &val.to_le_bytes())?;
        Ok(())
    }

    pub fn get_mac(&mut self) -> Result<[u8; 6]> {
        let data = self.iovar_get("cur_etheraddr", 6)?;
        let mut mac = [0u8; 6];
        mac.copy_from_slice(&data[..6]);
        Ok(mac)
    }

    pub fn set_infra(&mut self, infra: bool) -> Result<()> {
        self.cmd_u32(BRCMF_C_SET_INFRA, u32::from(infra))
    }

    pub fn set_auth(&mut self, auth: u32) -> Result<()> {
        self.cmd_u32(BRCMF_C_SET_AUTH, auth)
    }

    pub fn set_wsec(&mut self, wsec: u32) -> Result<()> {
        self.cmd_u32(BRCMF_C_SET_WSEC, wsec)
    }

    pub fn set_wpa_auth(&mut self, auth: u32) -> Result<()> {
        self.iovar_set("wpa_auth", &auth.to_le_bytes())
    }

    pub fn disable_arp_offload(&mut self) -> Result<()> {
        self.iovar_set("arp_ol", &0u32.to_le_bytes())
    }

    pub fn set_ssid(&mut self, ssid: &[u8]) -> Result<()> {
        if ssid.len() > SSID_MAX_LEN {
            return Err("brcmf: ssid too long");
        }
        let mut payload = [0u8; SSID_LE_LEN];
        payload[..4].copy_from_slice(&(ssid.len() as u32).to_le_bytes());
        payload[4..4 + ssid.len()].copy_from_slice(ssid);
        self.bcdc_control(BRCMF_C_SET_SSID, true, &payload)?;
        Ok(())
    }

    pub fn set_key(&mut self, key_idx: u8, key: &[u8], pairwise: bool) -> Result<()> {
        if key.len() != 16 {
            return Err("brcmf: ccmp key must be 16 bytes");
        }
        if key_idx >= BRCMF_MAX_DEFAULT_KEYS {
            return Err("brcmf: invalid key index");
        }
        let mut payload = [0u8; WSEC_KEY_LEN];
        payload[0..4].copy_from_slice(&u32::from(key_idx).to_le_bytes());
        payload[4..8].copy_from_slice(&16u32.to_le_bytes());
        payload[8..24].copy_from_slice(key);
        payload[112..116].copy_from_slice(&CRYPTO_ALGO_AES_CCM.to_le_bytes());
        let flags = if pairwise { 0 } else { BRCMF_KEY_FLAG_PRIMARY };
        payload[116..120].copy_from_slice(&flags.to_le_bytes());
        self.bcdc_control(BRCMF_C_SET_KEY, true, &payload)?;
        Ok(())
    }

    pub fn rx_poll(&mut self) -> Result<RxPacket> {
        if let Some(pkt) = self.pending.pop_front() {
            return Ok(pkt);
        }
        for _ in 0..RX_CONTROL_SKIP_LIMIT {
            let Some((hdr, payload)) = self.read_sdpcm_frame()? else {
                return Ok(RxPacket::None);
            };
            if hdr.channel == SDPCM_CONTROL_CHANNEL {
                continue;
            }
            return self.demux_frame(&hdr, payload);
        }
        Ok(RxPacket::None)
    }

    pub fn tx_frame(&mut self, eth_frame: &[u8]) -> Result<()> {
        if eth_frame.is_empty() {
            return Err("brcmf: empty tx frame");
        }
        if self.flow_ctrl & SDPCM_FLOW_CTRL_PRIO0 != 0 {
            return Err("brcmf: tx flow controlled");
        }
        if self.tx_credits() == 0 {
            return Err("brcmf: tx credit window exhausted");
        }
        let hdr = BcdcDataHeader { flags: BCDC_DATA_FLAGS, priority: 0, flags2: 0, data_offset: 0 };
        let mut payload = Vec::with_capacity(BCDC_DATA_HDR_LEN + eth_frame.len());
        payload.extend_from_slice(&hdr.encode());
        payload.extend_from_slice(eth_frame);
        self.transmit_sdpcm(SDPCM_DATA_CHANNEL, &payload)
    }

    pub fn scan_results(&self) -> &[WifiScanEntry] {
        &self.scan_results
    }

    pub fn scan_complete(&self) -> bool {
        self.scan_complete
    }

    /// Process one firmware event payload (BCM event header + data).
    pub fn handle_event_payload(&mut self, payload: &[u8]) -> Result<BrcmfEvent> {
        let Some((hdr, data)) = parse_bcm_event_packet(payload)? else {
            return Ok(BrcmfEvent::Other { event_type: 0, status: 0 });
        };
        self.last_event = Some((hdr.event_type, hdr.status, hdr.reason, hdr.flags));
        match hdr.event_type {
            BRCMF_E_SET_SSID => {
                if hdr.status == BRCMF_E_STATUS_SUCCESS {
                    if hdr.addr != [0u8; 6] {
                        self.bssid = Some(hdr.addr);
                    }
                    self.ssid_set_ok = true;
                    self.refresh_link_metrics_from_scan();
                    if self.open_assoc && self.link_up {
                        self.mark_established();
                    }
                } else if self.fwsup_active && hdr.status == BRCMF_E_STATUS_NO_NETWORKS {
                    self.assoc_error = Some("wifi: network not found");
                } else if self.open_assoc && hdr.status == BRCMF_E_STATUS_NO_NETWORKS {
                    self.assoc_error = Some("wifi: network not found");
                } else if self.associating {
                    self.assoc_error = Some("wifi: association failed");
                }
            }
            BRCMF_E_LINK => {
                if hdr.flags & BRCMF_EVENT_MSG_LINK != 0 {
                    self.link_up = true;
                    if hdr.addr != [0u8; 6] {
                        self.bssid = Some(hdr.addr);
                    }
                    self.refresh_link_metrics_from_scan();
                    if self.open_assoc {
                        self.mark_established();
                    } else if self.fwsup_active && self.psk_keyed {
                        self.mark_established();
                    }
                } else {
                    self.handle_link_down();
                }
            }
            BRCMF_E_DEAUTH
            | BRCMF_E_DEAUTH_IND
            | BRCMF_E_DISASSOC
            | BRCMF_E_DISASSOC_IND => {
                if self.connected {
                    self.handle_link_down();
                } else if self.associating {
                    self.link_up = false;
                    self.assoc_error = Some("wifi: association rejected");
                } else {
                    self.handle_link_down();
                }
            }
            BRCMF_E_PSK_SUP => {
                if hdr.status == BRCMF_SUP_KEYED {
                    self.psk_keyed = true;
                    if hdr.addr != [0u8; 6] {
                        self.bssid = Some(hdr.addr);
                    }
                    self.refresh_link_metrics_from_scan();
                    if self.fwsup_active && self.link_up {
                        self.mark_established();
                    }
                } else if hdr.status == BRCMF_SUP_BAD_KEY {
                    self.assoc_error = Some("wifi: bad passphrase");
                } else if hdr.status == BRCMF_SUP_TIMEOUT {
                    self.assoc_error = Some("wifi: 4-way handshake timeout");
                }
            }
            BRCMF_E_AUTH if hdr.status != BRCMF_E_STATUS_SUCCESS && self.associating => {
                self.assoc_error = Some("wifi: authentication failed");
            }
            _ => {}
        }
        let event = classify_event(&hdr, &data)?;
        match &event {
            BrcmfEvent::EscanResult(entries) => {
                self.scan_results.extend(entries.iter().cloned());
                normalize_scan_entries(&mut self.scan_results);
            }
            BrcmfEvent::ScanComplete => self.scan_complete = true,
            BrcmfEvent::Other { .. } => {}
        }
        Ok(event)
    }

    fn refresh_link_metrics_from_scan(&mut self) {
        if let Some(bssid) = self.bssid
            && let Some(e) = self.scan_results.iter().find(|e| e.bssid == bssid)
        {
            self.link_rssi = e.rssi;
            self.link_channel = e.channel;
            return;
        }
        if !self.assoc_ssid.is_empty()
            && let Some(e) = self.scan_results.iter().find(|e| e.essid == self.assoc_ssid)
        {
            if self.bssid.is_none() {
                self.bssid = Some(e.bssid);
            }
            self.link_rssi = e.rssi;
            self.link_channel = e.channel;
        }
    }

    pub fn take_last_event(&mut self) -> Option<(u32, u32, u32, u16)> {
        self.last_event.take()
    }

    pub fn assoc_error(&self) -> Option<&'static str> {
        self.assoc_error
    }

    /// Upload the Broadcom CLM regulatory blob via `clmload` iovar chunks.
    pub fn upload_clm(&mut self, clm: &[u8]) -> Result<()> {
        if clm.is_empty() {
            return Ok(());
        }
        const DL_HANDLER_VER: u16 = 1 << 12;
        const DL_BEGIN: u16 = 0x0002;
        const DL_END: u16 = 0x0004;
        const DL_TYPE_CLM: u16 = 2;
        const CHUNK_MAX: usize = 1400;

        let mut off = 0usize;
        while off < clm.len() {
            let end = (off + CHUNK_MAX).min(clm.len());
            let chunk = &clm[off..end];
            let mut flag = DL_HANDLER_VER;
            if off == 0 {
                flag |= DL_BEGIN;
            }
            if end == clm.len() {
                flag |= DL_END;
            }
            let mut payload = Vec::with_capacity(12 + chunk.len());
            payload.extend_from_slice(&flag.to_le_bytes());
            payload.extend_from_slice(&DL_TYPE_CLM.to_le_bytes());
            payload.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            payload.extend_from_slice(&0u32.to_le_bytes()); // crc = 0
            payload.extend_from_slice(chunk);
            self.iovar_set("clmload", &payload)?;
            off = end;
        }
        Ok(())
    }

    /// Post-boot firmware initialization: upload CLM blob, disable MPC power
    /// saving, enable scan/link events, select station mode, and bring radio UP.
    pub fn bring_up(&mut self, clm: &[u8]) -> Result<()> {
        let _ = self.upload_clm(clm);
        let _ = self.iovar_set("mpc", &0u32.to_le_bytes());
        let _ = self.bcdc_control(BRCMF_C_SET_INFRA, true, &1u32.to_le_bytes());
        self.bcdc_control(BRCMF_C_UP, true, &[])?;
        let mut mask = [0u8; 16];
        for bit in [0usize, 3, 5, 6, 7, 11, 12, 16, 26, 31, 46, 69] {
            mask[bit / 8] |= 1u8 << (bit % 8);
        }
        self.iovar_set("event_msgs", &mask)?;
        Ok(())
    }

    /// Issue a firmware `escan` request (74-byte `brcmf_escan_params_le`
    /// for a wildcard v1 scan: 8-byte escan header + 64-byte scan params +
    /// 2-byte channel_list padding, matching Linux's request size).
    pub fn start_scan(&mut self) -> Result<()> {
        self.scan_results.clear();
        self.scan_complete = false;
        let mut params = [0u8; 74];
        // escan header: version=1, action=1 (START), sync_id=1.
        params[0..4].copy_from_slice(&1u32.to_le_bytes());
        params[4..6].copy_from_slice(&1u16.to_le_bytes());
        params[6..8].copy_from_slice(&1u16.to_le_bytes());
        // brcmf_scan_params_le at offset 8:
        // [8..44]  ssid (36 bytes, zero = wildcard)
        // [44..50] bssid = broadcast FF:FF:FF:FF:FF:FF
        params[44..50].fill(0xFF);
        // [50] bss_type = 2 (ANY), [51] scan_type = 0 (ACTIVE)
        params[50] = 2;
        params[51] = 0;
        // [52..68] nprobes, active_time, passive_time, home_time = -1 (firmware defaults)
        for off in [52usize, 56, 60, 64] {
            params[off..off + 4].copy_from_slice(&(-1i32).to_le_bytes());
        }
        // [68..72] channel_num = 0 (scan all regulatory channels)
        if self.iovar_set("escan", &params).is_err() {
            self.bcdc_control(BRCMF_C_SCAN, true, &params[8..])?;
        }
        Ok(())
    }

    /// Drain currently pending receive frames, folding scan events into
    /// the stored scan results. Returns whether scan complete was seen.
    pub fn poll_scan(&mut self) -> Result<bool> {
        for _ in 0..RX_CONTROL_SKIP_LIMIT {
            match self.rx_poll()? {
                RxPacket::Event(ev) => {
                    self.handle_event_payload(&ev)?;
                }
                RxPacket::Data(eth) => {
                    let _ = self.handle_rx_data(&eth)?;
                }
                RxPacket::None => break,
            }
        }
        Ok(self.scan_complete)
    }

    /// Start a scan and poll up to `attempts` times for completion.
    pub fn scan_blocking(&mut self, attempts: usize) -> Result<Vec<WifiScanEntry>> {
        self.start_scan()?;
        for _ in 0..attempts {
            if self.poll_scan()? {
                return Ok(self.scan_results.clone());
            }
            self.bus.delay_us(self.cfg.poll_delay_us);
        }
        Err("brcmf: scan timeout")
    }

    fn handle_rx_data(&mut self, eth: &[u8]) -> Result<Option<InstalledKeys>> {
        if eth.len() >= ETH_HDR_LEN
            && u16::from_be_bytes([eth[12], eth[13]]) == wpa2::ETHERTYPE_EAPOL
            && self.wpa.is_some()
        {
            return self.handle_eapol_frame(eth);
        }
        Ok(None)
    }

    /// Pull the next non-EAPOL receive frame, processing firmware events
    /// and any in-progress WPA2 EAPOL handshake frames along the way.
    pub fn rx_next_frame(&mut self) -> Result<Option<Vec<u8>>> {
        for _ in 0..RX_CONTROL_SKIP_LIMIT {
            match self.rx_poll()? {
                RxPacket::Event(ev) => {
                    self.handle_event_payload(&ev)?;
                }
                RxPacket::Data(eth) => {
                    if self.handle_rx_data(&eth)?.is_some() {
                        continue;
                    }
                    if eth.len() >= ETH_HDR_LEN
                        && u16::from_be_bytes([eth[12], eth[13]]) == wpa2::ETHERTYPE_EAPOL
                        && self.wpa.is_some()
                    {
                        continue;
                    }
                    return Ok(Some(eth));
                }
                RxPacket::None => return Ok(None),
            }
        }
        Ok(None)
    }

    pub fn connect_open(&mut self, ssid: &[u8]) -> Result<()> {
        if ssid.is_empty() || ssid.len() > SSID_MAX_LEN {
            return Err("brcmf: invalid ssid length");
        }
        self.set_infra(true)?;
        self.set_auth(0)?;
        self.set_wsec(0)?;
        self.set_wpa_auth(WPA_AUTH_DISABLED)?;
        self.wpa = None;
        self.fwsup_active = false;
        self.fwsup_ssid.clear();
        self.connected = false;
        self.associating = true;
        self.open_assoc = true;
        self.ssid_set_ok = false;
        self.assoc_ssid = ssid.to_vec();
        self.link_up = false;
        self.psk_keyed = false;
        self.assoc_error = None;
        self.last_event = None;
        self.bssid = None;
        self.link_rssi = 0;
        self.link_channel = 0;
        self.link_lost_pending = false;
        self.link_change_pending = None;
        if let Err(e) = self.set_ssid(ssid) {
            self.associating = false;
            self.open_assoc = false;
            self.assoc_ssid.clear();
            return Err(e);
        }
        Ok(())
    }

    /// Upload a WPA2 passphrase (8..=63 bytes, firmware runs PBKDF2) or
    /// 64-hex-char raw PMK to BCM43455's on-chip supplicant (`BRCMF_C_SET_WSEC_PMK`).
    pub fn set_wsec_pmk(&mut self, psk: &[u8]) -> Result<()> {
        if psk.len() < 8 || psk.len() > 64 {
            return Err("brcmf: invalid psk length");
        }
        let is_hex_pmk = psk.len() == 64 && psk.iter().all(|b| b.is_ascii_hexdigit());
        if psk.len() == 64 && !is_hex_pmk {
            return Err("brcmf: invalid hex psk");
        }
        let mut payload = [0u8; 68];
        payload[0..2].copy_from_slice(&(psk.len() as u16).to_le_bytes());
        let flags = if is_hex_pmk { 0u16 } else { BRCMF_WSEC_PASSPHRASE };
        payload[2..4].copy_from_slice(&flags.to_le_bytes());
        payload[4..4 + psk.len()].copy_from_slice(psk);
        self.bcdc_control(BRCMF_C_SET_WSEC_PMK, true, &payload)?;
        Ok(())
    }

    /// Associate with a WPA2-PSK AP using BCM43455's on-chip 4-way supplicant
    /// (`sup_wpa=1` + `BRCMF_C_SET_WSEC_PMK`). Completion arrives via
    /// `BRCMF_E_PSK_SUP` (`status == 6` / `WLC_SUP_KEYED`) and `BRCMF_E_LINK`.
    pub fn connect_wpa2_psk_fwsup(&mut self, ssid: &[u8], psk: &[u8]) -> Result<()> {
        if ssid.is_empty() || ssid.len() > SSID_MAX_LEN {
            return Err("brcmf: invalid ssid length");
        }
        let _ = self.iovar_set("sup_wpa", &1u32.to_le_bytes());
        let _ = self.iovar_set("sup_wpa2_eapver", &(-1i32).to_le_bytes());
        let _ = self.iovar_set("sup_wpa_tmo", &2500u32.to_le_bytes());
        self.set_infra(true)?;
        self.set_auth(0)?;
        self.set_wsec(AES_ENABLED | TKIP_ENABLED)?;
        let _ = self.cmd_u32(BRCMF_C_SET_WPA_AUTH, WPA2_AUTH_PSK);
        let _ = self.set_wpa_auth(WPA2_AUTH_PSK);
        self.set_wsec_pmk(psk)?;
        self.wpa = None;
        self.fwsup_active = true;
        self.fwsup_ssid = ssid.to_vec();
        self.assoc_ssid = ssid.to_vec();
        self.connected = false;
        self.associating = true;
        self.open_assoc = false;
        self.ssid_set_ok = false;
        self.link_up = false;
        self.psk_keyed = false;
        self.assoc_error = None;
        self.last_event = None;
        self.bssid = None;
        self.link_rssi = 0;
        self.link_channel = 0;
        self.link_lost_pending = false;
        self.link_change_pending = None;
        if let Err(e) = self.set_ssid(ssid) {
            self.fwsup_active = false;
            self.fwsup_ssid.clear();
            self.assoc_ssid.clear();
            self.associating = false;
            return Err(e);
        }
        Ok(())
    }

    /// Configure a WPA2-PSK association and arm the 4-way handshake
    /// state machine.  `psk` is either a 64-hex-digit raw PSK or an
    /// 8..=63 byte passphrase.
    pub fn connect_wpa2_psk(
        &mut self,
        ssid: &[u8],
        psk: &[u8],
        spa: [u8; 6],
        snonce: [u8; 32],
    ) -> Result<()> {
        let pmk = wpa2::pmk_from_psk(ssid, psk)?;
        self.set_infra(true)?;
        self.set_auth(0)?;
        self.set_wsec(AES_ENABLED)?;
        self.set_wpa_auth(WPA2_AUTH_PSK)?;
        self.set_ssid(ssid)?;
        self.wpa = Some(Wpa2Session {
            ssid: ssid.to_vec(),
            pmk,
            spa,
            snonce,
            supplicant: None,
            aa: None,
            phase: Wpa2Phase::WaitMsg1,
        });
        self.fwsup_active = false;
        self.fwsup_ssid.clear();
        self.assoc_ssid = ssid.to_vec();
        self.connected = false;
        self.associating = true;
        self.open_assoc = false;
        self.ssid_set_ok = false;
        self.link_up = false;
        self.psk_keyed = false;
        self.assoc_error = None;
        self.last_event = None;
        self.bssid = None;
        self.link_rssi = 0;
        self.link_channel = 0;
        self.link_lost_pending = false;
        self.link_change_pending = None;
        Ok(())
    }

    /// Feed one received EAPOL Ethernet frame into the 4-way handshake.
    /// Returns the installed keys when message 4 has been transmitted.
    pub fn handle_eapol_frame(&mut self, frame: &[u8]) -> Result<Option<InstalledKeys>> {
        if frame.len() < ETH_HDR_LEN {
            return Err("brcmf: short eapol frame");
        }
        if u16::from_be_bytes([frame[12], frame[13]]) != wpa2::ETHERTYPE_EAPOL {
            return Err("brcmf: not an eapol frame");
        }
        let mut src = [0u8; 6];
        src.copy_from_slice(&frame[6..12]);
        let key: EapolKeyFrame = wpa2::parse_eapol_key_from_ethernet(frame)?;
        let (out, maybe_keys, aa, ssid_lookup) = {
            let Some(sess) = self.wpa.as_mut() else {
                return Err("brcmf: no pending wpa2 connection");
            };
            match sess.phase {
                Wpa2Phase::WaitMsg1 => {
                    if key.key_info & KEY_INFO_ACK == 0 || key.key_info & KEY_INFO_MIC != 0 {
                        return Err("brcmf: expected eapol msg1");
                    }
                    if sess.aa.is_none() {
                        sess.aa = Some(src);
                    }
                    let aa = sess.aa.ok_or("brcmf: missing bssid")?;
                    if sess.supplicant.is_none() {
                        let supp = Wpa2Supplicant::from_pmk(
                            &sess.ssid,
                            sess.pmk,
                            sess.spa,
                            aa,
                            sess.snonce,
                        )?;
                        sess.supplicant = Some(supp);
                    }
                    let supp = sess.supplicant.as_mut().ok_or("brcmf: missing supplicant")?;
                    let msg2 = supp.handle_msg1(&key)?;
                    let eapol = msg2.to_eapol_bytes()?;
                    let out = build_eapol_ethernet(aa, sess.spa, &eapol);
                    sess.phase = Wpa2Phase::WaitMsg3;
                    (out, None, aa, sess.ssid.clone())
                }
                Wpa2Phase::WaitMsg3 => {
                    if key.key_info & KEY_INFO_MIC == 0 {
                        return Err("brcmf: expected eapol msg3");
                    }
                    let aa = sess.aa.ok_or("brcmf: missing bssid")?;
                    let supp = sess.supplicant.as_mut().ok_or("brcmf: missing supplicant")?;
                    let (msg4, keys) = supp.handle_msg3(&key)?;
                    let eapol = msg4.to_eapol_bytes()?;
                    let out = build_eapol_ethernet(aa, sess.spa, &eapol);
                    sess.phase = Wpa2Phase::Installed;
                    (out, Some(keys), aa, sess.ssid.clone())
                }
                Wpa2Phase::Installed => return Err("brcmf: eapol handshake already complete"),
            }
        };
        self.tx_frame(&out)?;
        if let Some(keys) = maybe_keys {
            self.set_key(0, &keys.ptk_tk, true)?;
            if let Some((gtk, key_id)) = keys.gtk {
                self.set_key(key_id, &gtk, false)?;
            }
            self.link_up = true;
            self.bssid = Some(aa);
            if let Some(entry) = self.scan_results.iter().find(|e| e.bssid == aa) {
                self.link_rssi = entry.rssi;
                self.link_channel = entry.channel;
            } else if let Some(entry) = self.scan_results.iter().find(|e| e.essid == ssid_lookup) {
                self.link_rssi = entry.rssi;
                self.link_channel = entry.channel;
            }
            self.mark_established();
            return Ok(Some(keys));
        }
        Ok(None)
    }

    pub fn disconnect(&mut self) -> Result<()> {
        let res = self.bcdc_control(BRCMF_C_DISASSOC, true, &[]);
        self.clear_association_state();
        self.assoc_error = None;
        self.last_event = None;
        self.link_lost_pending = false;
        self.link_change_pending = None;
        res?;
        Ok(())
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn link_info(&self) -> Option<WifiLinkInfo> {
        if !self.connected {
            return None;
        }
        Some(WifiLinkInfo {
            bssid: self.bssid.unwrap_or([0u8; 6]),
            rssi: self.link_rssi,
            channel: self.link_channel,
        })
    }

    pub fn query_rssi(&mut self) -> Result<i32> {
        let data = self.iovar_get("rssi", 4)?;
        let rssi = i32::from_le_bytes([data[0], data[1], data[2], data[3]]);
        self.link_rssi = rssi;
        Ok(rssi)
    }

    pub fn query_bssid(&mut self) -> Result<[u8; 6]> {
        let data = self.bcdc_control(BRCMF_C_GET_BSSID, false, &[])?;
        if data.len() < 6 {
            return Err("brcmf: short bssid response");
        }
        let mut bssid = [0u8; 6];
        bssid.copy_from_slice(&data[..6]);
        if self.connected {
            self.bssid = Some(bssid);
        }
        Ok(bssid)
    }

    pub fn query_ssid(&mut self) -> Result<Vec<u8>> {
        let data = self.bcdc_control(BRCMF_C_GET_SSID, false, &[])?;
        if data.len() < 4 {
            return Err("brcmf: short ssid response");
        }
        let len = get_le32(&data, 0) as usize;
        if len > SSID_MAX_LEN || data.len() < 4 + len {
            return Err("brcmf: bad ssid response");
        }
        Ok(data[4..4 + len].to_vec())
    }

    pub fn query_status(&mut self) -> Result<BrcmfStatus> {
        let rssi = self.query_rssi()?;
        let bssid = self.query_bssid()?;
        let ssid = self.query_ssid()?;
        let connected = self.connected;
        let channel = self
            .scan_results
            .iter()
            .find(|e| e.bssid == bssid)
            .map(|e| e.channel)
            .unwrap_or(self.link_channel);
        Ok(BrcmfStatus { connected, ssid, bssid, rssi, channel })
    }
}
