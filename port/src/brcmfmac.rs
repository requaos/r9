//! Broadcom BCM43456 (AP6256) FullMAC Wi-Fi core over SDIO.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;

use crate::Result;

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
pub const BCM43456_CR4_WRAP_BASE: u32 = 0x1810_0000;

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

pub const BRCMF_C_SET_INFRA: u32 = 20;
pub const BRCMF_C_SET_AUTH: u32 = 22;
pub const BRCMF_C_SET_SSID: u32 = 26;
pub const BRCMF_C_SET_KEY: u32 = 45;
pub const BRCMF_C_SET_WSEC: u32 = 134;
pub const BRCMF_C_GET_VAR: u32 = 262;
pub const BRCMF_C_SET_VAR: u32 = 263;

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
    fn cmd52_read(&mut self, func: u8, addr: u32) -> crate::Result<u8>;
    fn cmd52_write(&mut self, func: u8, addr: u32, val: u8) -> crate::Result<()>;
    fn cmd53_read(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        buf: &mut [u8],
    ) -> crate::Result<()>;
    fn cmd53_write(
        &mut self,
        func: u8,
        addr: u32,
        incr: bool,
        block_mode: bool,
        data: &[u8],
    ) -> crate::Result<()>;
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
        self.bus.cmd52_write(SDIO_FUNC0, CCCR_IOEX, ioex | IOEX_FUNC1 | IOEX_FUNC2)?;
        self.poll_cmd52(
            SDIO_FUNC0,
            CCCR_IORX,
            IORX_FUNC1,
            IORX_FUNC1,
            "brcmf: func1 ready timeout",
        )?;
        let _ = self.bus.cmd52_read(SDIO_FUNC0, CCCR_INTX)?;
        let ifc = self.bus.cmd52_read(SDIO_FUNC0, CCCR_BUS_IF_CTRL)?;
        self.bus.cmd52_write(SDIO_FUNC0, CCCR_BUS_IF_CTRL, ifc | BUS_IF_CTRL_4BIT)?;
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
        self.enable_backplane_clock()
    }

    fn write_block_size(&mut self, lo: u32, hi: u32, size: u16) -> Result<()> {
        self.bus.cmd52_write(SDIO_FUNC0, lo, (size & 0xFF) as u8)?;
        self.bus.cmd52_write(SDIO_FUNC0, hi, (size >> 8) as u8)?;
        Ok(())
    }

    pub fn enable_backplane_clock(&mut self) -> Result<()> {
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
        self.bus.cmd53_read(SDIO_FUNC1, off, false, false, &mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    pub fn backplane_write32(&mut self, addr: u32, val: u32) -> Result<()> {
        self.set_backplane_window(addr)?;
        let off = (addr & SBSDIO_SB_OFT_ADDR_MASK) | SBSDIO_SB_ACCESS_2_4B_FLAG;
        self.bus.cmd53_write(SDIO_FUNC1, off, false, false, &val.to_le_bytes())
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
        Ok(id)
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
        self.poll_cmd52(SDIO_FUNC0, CCCR_IORX, F2_READY, F2_READY, "brcmf: F2 ready timeout")?;
        Ok(())
    }

    pub fn boot(&mut self, fw: &[u8], nvram_txt: &[u8]) -> Result<()> {
        self.init_sdio()?;
        self.probe_chip()?;
        let rstvec = self.upload_firmware(fw, nvram_txt)?;
        self.release_cr4(rstvec)?;
        self.wait_f2_ready()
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
            self.f2_read(&mut frame[SDPCM_RX_FIRST_READ..])?;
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
}
