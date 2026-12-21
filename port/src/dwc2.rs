//! Synopsys DesignWare USB 2.0 OTG (DWC2) host core for BCM2711.
//! Register-level driver, `no_std`, pure, MMIO behind [`Mmio32`].

use crate::Result;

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

pub const DWC2_BASE: u64 = 0xFE98_0000;

// Global registers.
pub const GOTGCTL: usize = 0x000;
pub const GAHBCFG: usize = 0x008;
pub const GUSBCFG: usize = 0x00C;
pub const GRSTCTL: usize = 0x010;
pub const GINTSTS: usize = 0x014;
pub const GINTMSK: usize = 0x018;
pub const GRXFSIZ: usize = 0x024;
pub const GNPTXFSIZ: usize = 0x028;
pub const GHWCFG1: usize = 0x044;
pub const GHWCFG2: usize = 0x048;
pub const GHWCFG3: usize = 0x04C;
pub const GHWCFG4: usize = 0x050;
pub const HPTXFSIZ: usize = 0x100;

pub const GUSBCFG_FORCE_HOST: u32 = 1 << 29;
pub const GUSBCFG_FORCE_DEV: u32 = 1 << 30;

pub const GRSTCTL_CSFTRST: u32 = 1 << 0;
pub const GRSTCTL_RXFFLSH: u32 = 1 << 4;
pub const GRSTCTL_TXFFLSH: u32 = 1 << 5;
pub const GRSTCTL_TXFNUM_SHIFT: u32 = 6;
pub const GRSTCTL_TXFNUM_MASK: u32 = 0x1F << GRSTCTL_TXFNUM_SHIFT;
pub const GRSTCTL_AHBIDLE: u32 = 1 << 31;
pub const TX_FIFO_FLUSH_ALL: u8 = 0x10;

pub const GAHBCFG_GINTMSK: u32 = 1 << 0;
pub const GAHBCFG_DMAEN: u32 = 1 << 5;

pub const GHWCFG3_DFIFO_DEPTH_SHIFT: u32 = 16;
pub const GHWCFG3_DFIFO_DEPTH_MASK: u32 = 0xFFFF << GHWCFG3_DFIFO_DEPTH_SHIFT;
pub const GHWCFG2_NUM_CHANNELS_SHIFT: u32 = 14;
pub const GHWCFG2_NUM_CHANNELS_MASK: u32 = 0xF;

// Host configuration and port control.
pub const HCFG: usize = 0x400;
pub const HPRT0: usize = 0x440;

pub const HCFG_FSLSPCLKSEL_MASK: u32 = 0x3;
pub const HCFG_FSLSPCLKSEL_30_60: u32 = 0;
pub const HCFG_FSLSPCLKSEL_48: u32 = 1;
pub const HCFG_FSLSPCLKSEL_6: u32 = 2;
pub const HCFG_FSLSSUPP: u32 = 1 << 2;

pub const HPRT0_PCSTS: u32 = 1 << 0;
pub const HPRT0_PCDET: u32 = 1 << 1;
pub const HPRT0_PENA: u32 = 1 << 2;
pub const HPRT0_PENCHNG: u32 = 1 << 3;
pub const HPRT0_POCCHNG: u32 = 1 << 4;
pub const HPRT0_POCA: u32 = 1 << 5;
pub const HPRT0_PRESUME: u32 = 1 << 6;
pub const HPRT0_PSUSP: u32 = 1 << 7;
pub const HPRT0_PRST: u32 = 1 << 8;
pub const HPRT0_PPWR: u32 = 1 << 12;
pub const HPRT0_SPEED_SHIFT: u32 = 17;
pub const HPRT0_SPEED_MASK: u32 = 0x3 << HPRT0_SPEED_SHIFT;
pub const HPRT0_W1C_MASK: u32 = HPRT0_PENA | HPRT0_PCDET | HPRT0_PENCHNG | HPRT0_POCCHNG;
pub const HPRT0_RESET_HOLD_POLLS: usize = 10;

// FIFO partitioning.
pub const FIFO_RAM_WORDS: u32 = 1024;
pub const FIFO_MIN_RX_WORDS: u32 = 16;
pub const FIFO_MIN_TX_WORDS: u32 = 16;
pub const GRXFSIZ_DEPTH_MASK: u32 = 0xFFFF;
pub const GNPTXFSIZ_DEPTH_MASK: u32 = 0xFFFF;
pub const GNPTXFSIZ_START_SHIFT: u32 = 16;

// Host channels.
pub const HOST_CH_BASE: usize = 0x500;
pub const HOST_CH_STRIDE: usize = 0x20;
pub const MAX_CHANNELS: usize = 8;

pub const CH_HCCHAR: usize = 0x00;
pub const CH_HCSPLT: usize = 0x04;
pub const CH_HCINT: usize = 0x08;
pub const CH_HCINTMSK: usize = 0x0C;
pub const CH_HCTSIZ: usize = 0x10;
pub const CH_HCDMA: usize = 0x14;
pub const CH_HCDMAB: usize = 0x18;

pub const HCCHAR_MPS_MASK: u32 = 0x7FF;
pub const HCCHAR_EPDIR_IN: u32 = 1 << 11;
pub const HCCHAR_EPNUM_SHIFT: u32 = 12;
pub const HCCHAR_EPNUM_MASK: u32 = 0x7 << HCCHAR_EPNUM_SHIFT;
pub const HCCHAR_EPTYPE_SHIFT: u32 = 17;
pub const HCCHAR_EPTYPE_MASK: u32 = 0x3 << HCCHAR_EPTYPE_SHIFT;
pub const HCCHAR_MULT_SHIFT: u32 = 19;
pub const HCCHAR_MULT_MASK: u32 = 0x3 << HCCHAR_MULT_SHIFT;
pub const HCCHAR_DEVADDR_SHIFT: u32 = 22;
pub const HCCHAR_DEVADDR_MASK: u32 = 0x7F << HCCHAR_DEVADDR_SHIFT;
pub const HCCHAR_ODDFRM: u32 = 1 << 29;
pub const HCCHAR_CHDIS: u32 = 1 << 30;
pub const HCCHAR_CHENA: u32 = 1 << 31;

pub const HCSPLT_PORTADDR_MASK: u32 = 0x7F;
pub const HCSPLT_HUBADDR_SHIFT: u32 = 7;
pub const HCSPLT_HUBADDR_MASK: u32 = 0x7F << HCSPLT_HUBADDR_SHIFT;
pub const HCSPLT_XACTPOS_SHIFT: u32 = 14;
pub const HCSPLT_XACTPOS_MASK: u32 = 0x3 << HCSPLT_XACTPOS_SHIFT;
pub const HCSPLT_COMPLSPLT: u32 = 1 << 16;
pub const HCSPLT_SPLITEN: u32 = 1 << 31;

pub const HCINT_XFERCOMPL: u32 = 1 << 0;
pub const HCINT_CHHLTD: u32 = 1 << 1;
pub const HCINT_AHBERR: u32 = 1 << 2;
pub const HCINT_STALL: u32 = 1 << 3;
pub const HCINT_NAK: u32 = 1 << 4;
pub const HCINT_ACK: u32 = 1 << 5;
pub const HCINT_NYET: u32 = 1 << 6;
pub const HCINT_TXERR: u32 = 1 << 7;
pub const HCINT_BBERR: u32 = 1 << 8;
pub const HCINT_FRMOVR: u32 = 1 << 9;
pub const HCINT_DTERR: u32 = 1 << 10;
pub const HCINT_BNA: u32 = 1 << 11;
pub const HCINT_XCS_XACT: u32 = 1 << 12;
pub const HCINT_ALL_MASK: u32 = 0x1FFF;
pub const HCINT_ERROR_MASK: u32 = HCINT_AHBERR
    | HCINT_TXERR
    | HCINT_BBERR
    | HCINT_FRMOVR
    | HCINT_DTERR
    | HCINT_BNA
    | HCINT_XCS_XACT;

pub const HCTSIZ_XFERSIZE_MASK: u32 = 0x7FFFF;
pub const HCTSIZ_PKTCNT_SHIFT: u32 = 19;
pub const HCTSIZ_PKTCNT_MASK: u32 = 0x3FF << HCTSIZ_PKTCNT_SHIFT;
pub const HCTSIZ_PID_SHIFT: u32 = 29;
pub const HCTSIZ_PID_MASK: u32 = 0x3 << HCTSIZ_PID_SHIFT;
pub const HCTSIZ_MAX_XFER_SIZE: u32 = 0x7FFFF;
pub const HCTSIZ_MAX_PKT_COUNT: u16 = 0x3FF;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSpeed {
    High,
    Full,
    Low,
}

impl PortSpeed {
    pub const fn bits(self) -> u32 {
        match self {
            Self::High => 0,
            Self::Full => 1,
            Self::Low => 2,
        }
    }

    pub const fn from_bits(bits: u32) -> Option<Self> {
        match bits & 0x3 {
            0 => Some(Self::High),
            1 => Some(Self::Full),
            2 => Some(Self::Low),
            _ => None,
        }
    }

    pub const fn from_hprt0(hprt0: u32) -> Option<Self> {
        Self::from_bits((hprt0 & HPRT0_SPEED_MASK) >> HPRT0_SPEED_SHIFT)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum EndpointType {
    Control = 0,
    Isochronous = 1,
    Bulk = 2,
    Interrupt = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Pid {
    Data0 = 0,
    Mdata = 1,
    Data1 = 2,
    Setup = 3,
}

impl Pid {
    pub const fn toggle_data(self) -> Self {
        match self {
            Self::Data0 => Self::Data1,
            Self::Data1 => Self::Data0,
            other => other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SplitXactPos {
    All = 0,
    Begin = 1,
    Mid = 2,
    End = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelConfig {
    pub dev_addr: u8,
    pub ep_num: u8,
    pub ep_type: EndpointType,
    pub direction_in: bool,
    pub mps: u16,
    pub mult: u8,
    pub odd_frame: bool,
}

impl ChannelConfig {
    pub fn encode(&self) -> Result<u32> {
        if u32::from(self.mps) > HCCHAR_MPS_MASK {
            return Err("dwc2: mps out of range");
        }
        if u32::from(self.ep_num) > (HCCHAR_EPNUM_MASK >> HCCHAR_EPNUM_SHIFT) {
            return Err("dwc2: endpoint number out of range");
        }
        if u32::from(self.dev_addr) > (HCCHAR_DEVADDR_MASK >> HCCHAR_DEVADDR_SHIFT) {
            return Err("dwc2: device address out of range");
        }
        if u32::from(self.mult) > (HCCHAR_MULT_MASK >> HCCHAR_MULT_SHIFT) {
            return Err("dwc2: mult out of range");
        }
        let mut v = u32::from(self.mps);
        if self.direction_in {
            v |= HCCHAR_EPDIR_IN;
        }
        v |= (u32::from(self.ep_num) << HCCHAR_EPNUM_SHIFT) & HCCHAR_EPNUM_MASK;
        v |= ((self.ep_type as u32) << HCCHAR_EPTYPE_SHIFT) & HCCHAR_EPTYPE_MASK;
        v |= (u32::from(self.mult) << HCCHAR_MULT_SHIFT) & HCCHAR_MULT_MASK;
        v |= (u32::from(self.dev_addr) << HCCHAR_DEVADDR_SHIFT) & HCCHAR_DEVADDR_MASK;
        if self.odd_frame {
            v |= HCCHAR_ODDFRM;
        }
        Ok(v)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferSpec {
    pub pid: Pid,
    pub xfer_size: u32,
    pub pkt_count: u16,
}

impl TransferSpec {
    pub fn encode_hctsiz(&self) -> Result<u32> {
        if self.xfer_size > HCTSIZ_MAX_XFER_SIZE {
            return Err("dwc2: transfer size out of range");
        }
        if self.pkt_count > HCTSIZ_MAX_PKT_COUNT {
            return Err("dwc2: packet count out of range");
        }
        Ok((self.xfer_size & HCTSIZ_XFERSIZE_MASK)
            | ((u32::from(self.pkt_count) << HCTSIZ_PKTCNT_SHIFT) & HCTSIZ_PKTCNT_MASK)
            | ((self.pid as u32) << HCTSIZ_PID_SHIFT))
    }
}

pub fn encode_hctsiz(pid: Pid, xfer_size: u32, pkt_count: u16) -> Result<u32> {
    TransferSpec { pid, xfer_size, pkt_count }.encode_hctsiz()
}

pub const fn encode_hcdma(addr: u32) -> u32 {
    addr
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitSpec {
    pub hub_addr: u8,
    pub port_addr: u8,
    pub xact_pos: SplitXactPos,
    pub complete_split: bool,
}

impl SplitSpec {
    pub const fn new(
        hub_addr: u8,
        port_addr: u8,
        xact_pos: SplitXactPos,
        complete_split: bool,
    ) -> Self {
        Self { hub_addr, port_addr, xact_pos, complete_split }
    }

    pub fn encode(&self) -> Result<u32> {
        if u32::from(self.hub_addr) > (HCSPLT_HUBADDR_MASK >> HCSPLT_HUBADDR_SHIFT) {
            return Err("dwc2: split hub address out of range");
        }
        if u32::from(self.port_addr) > HCSPLT_PORTADDR_MASK {
            return Err("dwc2: split port address out of range");
        }
        let mut v = (u32::from(self.port_addr) & HCSPLT_PORTADDR_MASK)
            | ((u32::from(self.hub_addr) << HCSPLT_HUBADDR_SHIFT) & HCSPLT_HUBADDR_MASK)
            | ((self.xact_pos as u32) << HCSPLT_XACTPOS_SHIFT)
            | HCSPLT_SPLITEN;
        if self.complete_split {
            v |= HCSPLT_COMPLSPLT;
        }
        Ok(v)
    }
}

pub fn encode_split(spec: &SplitSpec) -> Result<u32> {
    spec.encode()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FifoLayout {
    pub rx_fifo_words: u32,
    pub tx_fifo_start: u32,
    pub tx_fifo_words: u32,
}

impl FifoLayout {
    pub fn grxfsiz(&self) -> u32 {
        self.rx_fifo_words & GRXFSIZ_DEPTH_MASK
    }

    pub fn gnptxfsiz(&self) -> u32 {
        ((self.tx_fifo_start & 0xFFFF) << GNPTXFSIZ_START_SHIFT)
            | (self.tx_fifo_words & GNPTXFSIZ_DEPTH_MASK)
    }
}

pub fn partition_fifos(rx_words: u32, tx_words: u32, total_words: u32) -> Result<FifoLayout> {
    if rx_words < FIFO_MIN_RX_WORDS {
        return Err("dwc2: rx fifo below minimum");
    }
    if tx_words < FIFO_MIN_TX_WORDS {
        return Err("dwc2: tx fifo below minimum");
    }
    if rx_words > GRXFSIZ_DEPTH_MASK || tx_words > GNPTXFSIZ_DEPTH_MASK {
        return Err("dwc2: fifo depth exceeds field width");
    }
    let total = rx_words.checked_add(tx_words).ok_or("dwc2: fifo size overflow")?;
    if total > total_words {
        return Err("dwc2: fifo allocation exceeds ram");
    }
    Ok(FifoLayout { rx_fifo_words: rx_words, tx_fifo_start: rx_words, tx_fifo_words: tx_words })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelResult {
    Pending,
    Complete,
    Nak,
    Stall,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelIrq(pub u32);

impl ChannelIrq {
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn has(self, mask: u32) -> bool {
        self.0 & mask != 0
    }

    pub const fn error_bits(self) -> u32 {
        self.0 & HCINT_ERROR_MASK
    }

    pub const fn decode(self) -> ChannelResult {
        decode_channel_irq(self.0)
    }
}

pub const fn decode_channel_irq(bits: u32) -> ChannelResult {
    if bits & HCINT_ERROR_MASK != 0 {
        ChannelResult::Error
    } else if bits & HCINT_STALL != 0 {
        ChannelResult::Stall
    } else if bits & HCINT_XFERCOMPL != 0 {
        ChannelResult::Complete
    } else if bits & (HCINT_NAK | HCINT_NYET) != 0 {
        ChannelResult::Nak
    } else {
        ChannelResult::Pending
    }
}

pub fn channel_offset(ch: usize, reg: usize) -> Result<usize> {
    if ch >= MAX_CHANNELS {
        return Err("dwc2: channel out of range");
    }
    Ok(HOST_CH_BASE + ch * HOST_CH_STRIDE + reg)
}

pub struct Dwc2<'a, M: Mmio32 + ?Sized> {
    regs: &'a M,
}

impl<'a, M: Mmio32 + ?Sized> Dwc2<'a, M> {
    pub const fn new(regs: &'a M) -> Self {
        Self { regs }
    }

    pub fn core_soft_reset(&self, timeout: usize) -> Result<()> {
        self.regs.write32(GRSTCTL, GRSTCTL_CSFTRST);
        for _ in 0..timeout {
            let v = self.regs.read32(GRSTCTL);
            if v & GRSTCTL_CSFTRST == 0 && v & GRSTCTL_AHBIDLE != 0 {
                return Ok(());
            }
        }
        Err("dwc2: core soft reset timeout")
    }

    fn wait_flush(&self, bit: u32, timeout: usize) -> Result<()> {
        for _ in 0..timeout {
            let v = self.regs.read32(GRSTCTL);
            if v & bit == 0 && v & GRSTCTL_AHBIDLE != 0 {
                return Ok(());
            }
        }
        Err("dwc2: fifo flush timeout")
    }

    pub fn flush_rx_fifo(&self, timeout: usize) -> Result<()> {
        self.regs.write32(GRSTCTL, GRSTCTL_RXFFLSH);
        self.wait_flush(GRSTCTL_RXFFLSH, timeout)
    }

    pub fn flush_tx_fifo(&self, fifo_num: u8, timeout: usize) -> Result<()> {
        if fifo_num > TX_FIFO_FLUSH_ALL {
            return Err("dwc2: invalid tx fifo number");
        }
        let val = GRSTCTL_TXFFLSH | ((u32::from(fifo_num) << GRSTCTL_TXFNUM_SHIFT) & GRSTCTL_TXFNUM_MASK);
        self.regs.write32(GRSTCTL, val);
        self.wait_flush(GRSTCTL_TXFFLSH, timeout)
    }

    pub fn flush_all_fifos(&self, timeout: usize) -> Result<()> {
        self.flush_rx_fifo(timeout)?;
        self.flush_tx_fifo(TX_FIFO_FLUSH_ALL, timeout)
    }

    pub fn force_host_mode(&self) -> u32 {
        let v = (self.regs.read32(GUSBCFG) & !GUSBCFG_FORCE_DEV) | GUSBCFG_FORCE_HOST;
        self.regs.write32(GUSBCFG, v);
        v
    }

    pub fn configure_ahb(&self, dma_enable: bool, global_int_mask: bool) -> u32 {
        let mut v = 0;
        if dma_enable {
            v |= GAHBCFG_DMAEN;
        }
        if global_int_mask {
            v |= GAHBCFG_GINTMSK;
        }
        self.regs.write32(GAHBCFG, v);
        v
    }

    pub fn configure_hcfg(&self, fsls_clksel: u32, fsls_supp: bool) -> Result<u32> {
        if fsls_clksel > HCFG_FSLSPCLKSEL_6 {
            return Err("dwc2: invalid phy clock select");
        }
        let mut v = fsls_clksel & HCFG_FSLSPCLKSEL_MASK;
        if fsls_supp {
            v |= HCFG_FSLSSUPP;
        }
        self.regs.write32(HCFG, v);
        Ok(v)
    }

    pub fn fifo_ram_words(&self) -> u32 {
        (self.regs.read32(GHWCFG3) & GHWCFG3_DFIFO_DEPTH_MASK) >> GHWCFG3_DFIFO_DEPTH_SHIFT
    }

    pub fn num_channels(&self) -> usize {
        let n = ((self.regs.read32(GHWCFG2) >> GHWCFG2_NUM_CHANNELS_SHIFT)
            & GHWCFG2_NUM_CHANNELS_MASK) as usize
            + 1;
        n.min(MAX_CHANNELS)
    }

    pub fn program_fifos(&self, layout: &FifoLayout) {
        self.regs.write32(GRXFSIZ, layout.grxfsiz());
        self.regs.write32(GNPTXFSIZ, layout.gnptxfsiz());
    }

    pub fn configure_fifos(&self, rx_words: u32, tx_words: u32, total_words: u32) -> Result<FifoLayout> {
        let layout = partition_fifos(rx_words, tx_words, total_words)?;
        self.program_fifos(&layout);
        Ok(layout)
    }

    pub fn hprt0(&self) -> u32 {
        self.regs.read32(HPRT0)
    }

    pub fn modify_hprt0(&self, set: u32, clear: u32) -> u32 {
        let cur = self.regs.read32(HPRT0);
        let val = ((cur & !HPRT0_W1C_MASK) & !clear) | (set & !HPRT0_W1C_MASK);
        self.regs.write32(HPRT0, val);
        val
    }

    pub fn ack_hprt0(&self, bits: u32) {
        self.regs.write32(HPRT0, bits & HPRT0_W1C_MASK);
    }

    pub fn set_port_power(&self, on: bool) -> u32 {
        if on {
            self.modify_hprt0(HPRT0_PPWR, 0)
        } else {
            self.modify_hprt0(0, HPRT0_PPWR)
        }
    }

    pub fn assert_port_reset(&self) -> u32 {
        self.modify_hprt0(HPRT0_PRST, 0)
    }

    pub fn deassert_port_reset(&self) -> u32 {
        self.modify_hprt0(0, HPRT0_PRST)
    }

    pub fn port_connected(&self) -> bool {
        self.regs.read32(HPRT0) & (HPRT0_PCSTS | HPRT0_PCDET) != 0
    }

    pub fn wait_port_connect(&self, timeout: usize) -> Result<()> {
        for _ in 0..timeout {
            if self.port_connected() {
                return Ok(());
            }
        }
        Err("dwc2: port connect timeout")
    }

    pub fn wait_port_enabled(&self, timeout: usize) -> Result<PortSpeed> {
        for _ in 0..timeout {
            let v = self.regs.read32(HPRT0);
            if v & HPRT0_PENA != 0 {
                return PortSpeed::from_hprt0(v).ok_or("dwc2: unknown port speed");
            }
        }
        Err("dwc2: port enable timeout")
    }

    pub fn reset_port(&self, hold_polls: usize, timeout: usize) -> Result<PortSpeed> {
        self.assert_port_reset();
        for _ in 0..hold_polls {
            let _ = self.regs.read32(HPRT0);
        }
        self.deassert_port_reset();
        self.wait_port_enabled(timeout)
    }

    pub fn host_init(&self, layout: &FifoLayout, timeout: usize) -> Result<PortSpeed> {
        self.core_soft_reset(timeout)?;
        self.force_host_mode();
        self.configure_ahb(false, false);
        self.configure_hcfg(HCFG_FSLSPCLKSEL_30_60, false)?;
        self.program_fifos(layout);
        self.set_port_power(true);
        self.wait_port_connect(timeout)?;
        self.reset_port(HPRT0_RESET_HOLD_POLLS, timeout)
    }

    pub fn setup_channel(
        &self,
        ch: usize,
        cfg: &ChannelConfig,
        xfer: &TransferSpec,
        dma_addr: u32,
        irq_mask: u32,
    ) -> Result<()> {
        let hcchar = cfg.encode()?;
        let hctsiz = xfer.encode_hctsiz()?;
        let char_off = channel_offset(ch, CH_HCCHAR)?;
        self.regs.write32(char_off, hcchar);
        self.regs.write32(channel_offset(ch, CH_HCSPLT)?, 0);
        self.regs.write32(channel_offset(ch, CH_HCINTMSK)?, irq_mask & HCINT_ALL_MASK);
        self.regs.write32(channel_offset(ch, CH_HCTSIZ)?, hctsiz);
        self.regs.write32(channel_offset(ch, CH_HCDMA)?, encode_hcdma(dma_addr));
        Ok(())
    }

    pub fn set_split(&self, ch: usize, split: SplitSpec) -> Result<()> {
        let v = split.encode()?;
        self.regs.write32(channel_offset(ch, CH_HCSPLT)?, v);
        Ok(())
    }

    pub fn clear_split(&self, ch: usize) -> Result<()> {
        self.regs.write32(channel_offset(ch, CH_HCSPLT)?, 0);
        Ok(())
    }

    pub fn start_channel(&self, ch: usize) -> Result<()> {
        let off = channel_offset(ch, CH_HCCHAR)?;
        let v = self.regs.read32(off);
        self.regs.write32(off, (v & !HCCHAR_CHDIS) | HCCHAR_CHENA);
        Ok(())
    }

    pub fn halt_channel(&self, ch: usize) -> Result<()> {
        let off = channel_offset(ch, CH_HCCHAR)?;
        let v = self.regs.read32(off);
        self.regs.write32(off, (v & !HCCHAR_CHENA) | HCCHAR_CHDIS);
        Ok(())
    }

    pub fn channel_irq(&self, ch: usize) -> Result<u32> {
        Ok(self.regs.read32(channel_offset(ch, CH_HCINT)?))
    }

    pub fn ack_channel_irq(&self, ch: usize, bits: u32) -> Result<()> {
        let off = channel_offset(ch, CH_HCINT)?;
        self.regs.write32(off, bits & HCINT_ALL_MASK);
        Ok(())
    }

    pub fn poll_channel(&self, ch: usize, timeout: usize) -> Result<ChannelResult> {
        let off = channel_offset(ch, CH_HCINT)?;
        for _ in 0..timeout {
            let bits = self.regs.read32(off);
            if bits != 0 {
                self.regs.write32(off, bits & HCINT_ALL_MASK);
                let res = decode_channel_irq(bits);
                if res != ChannelResult::Pending {
                    return Ok(res);
                }
            }
        }
        Err("dwc2: channel transfer timeout")
    }

    pub fn execute_channel(
        &self,
        ch: usize,
        cfg: &ChannelConfig,
        xfer: &TransferSpec,
        dma_addr: u32,
        irq_mask: u32,
        timeout: usize,
    ) -> Result<ChannelResult> {
        self.setup_channel(ch, cfg, xfer, dma_addr, irq_mask)?;
        self.start_channel(ch)?;
        self.poll_channel(ch, timeout)
    }
}
