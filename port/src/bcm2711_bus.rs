//! BCM2711 bus drivers: BSC I2C, SPI0/3-6, and legacy/40-bit DMA.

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

pub mod bsc {
    use crate::Result;
    use crate::bcm2711_bus::Mmio32;

    pub const BSC0_BASE: usize = 0xFE20_5000;
    pub const BSC1_BASE: usize = 0xFE80_4000;
    pub const BSC3_BASE: usize = 0xFE20_5600;
    pub const BSC4_BASE: usize = 0xFE20_5800;
    pub const BSC5_BASE: usize = 0xFE20_5A00;
    pub const BSC6_BASE: usize = 0xFE20_5C00;

    pub const C: usize = 0x00;
    pub const S: usize = 0x04;
    pub const DLEN: usize = 0x08;
    pub const A: usize = 0x0C;
    pub const FIFO: usize = 0x10;
    pub const DIV: usize = 0x14;

    pub const C_READ: u32 = 1 << 0;
    pub const C_CLEAR: u32 = (1 << 4) | (1 << 5);
    pub const C_ST: u32 = 1 << 7;
    pub const C_I2CEN: u32 = 1 << 15;

    pub const S_TA: u32 = 1 << 0;
    pub const S_DONE: u32 = 1 << 1;
    pub const S_TXD: u32 = 1 << 4;
    pub const S_RXD: u32 = 1 << 5;
    pub const S_ERR: u32 = 1 << 8;
    pub const S_CLKT: u32 = 1 << 9;

    pub const BSC_FIFO_DEPTH: usize = 16;
    pub const BSC_MAX_POLLS: usize = 10_000;
    pub const BSC_DIV_MIN: u32 = 2;
    pub const BSC_DIV_MAX: u32 = 0xFFFF;

    pub fn bsc_divider(core_clk_hz: u32, scl_hz: u32) -> Result<u32> {
        if core_clk_hz == 0 || scl_hz == 0 {
            return Err("bcm2711 bsc: zero clock rate");
        }
        let div = u64::from(core_clk_hz).div_ceil(u64::from(scl_hz));
        if div < u64::from(BSC_DIV_MIN) {
            return Err("bcm2711 bsc: scl exceeds core clock");
        }
        if div > u64::from(BSC_DIV_MAX) {
            return Err("bcm2711 bsc: divider out of range");
        }
        Ok(div as u32)
    }

    pub struct Bsc<M: Mmio32> {
        mmio: M,
        poll_limit: usize,
    }

    impl<M: Mmio32> Bsc<M> {
        pub const fn new(mmio: M) -> Self {
            Self { mmio, poll_limit: BSC_MAX_POLLS }
        }

        pub const fn with_poll_limit(mmio: M, poll_limit: usize) -> Self {
            Self { mmio, poll_limit }
        }

        pub fn set_poll_limit(&mut self, poll_limit: usize) {
            self.poll_limit = poll_limit;
        }

        pub fn init(&mut self, core_clk_hz: u32, scl_hz: u32) -> Result<()> {
            let div = bsc_divider(core_clk_hz, scl_hz)?;
            self.mmio.write32(DIV, div);
            self.mmio.write32(C, C_I2CEN | C_CLEAR);
            self.mmio.write32(S, S_DONE | S_ERR | S_CLKT);
            self.mmio.write32(C, C_I2CEN);
            Ok(())
        }

        fn validate_addr(addr7: u8) -> Result<()> {
            if addr7 > 0x7F {
                return Err("bcm2711 bsc: 7-bit address out of range");
            }
            Ok(())
        }

        fn prepare(&mut self, len: usize) -> Result<()> {
            if len > u32::MAX as usize {
                return Err("bcm2711 bsc: transfer too large");
            }
            self.mmio.write32(C, C_I2CEN | C_CLEAR);
            self.mmio.write32(S, S_DONE | S_ERR | S_CLKT);
            self.mmio.write32(DLEN, len as u32);
            Ok(())
        }

        fn start(&mut self, addr7: u8, read: bool) {
            self.mmio.write32(A, u32::from(addr7) << 1);
            let ctrl = C_I2CEN | C_ST | if read { C_READ } else { 0 };
            self.mmio.write32(C, ctrl);
        }

        fn run(&mut self, addr7: u8, tx: &[u8], rx: &mut [u8], read: bool) -> Result<()> {
            let len = if read { rx.len() } else { tx.len() };
            if read && len == 0 {
                return Ok(());
            }
            self.prepare(len)?;
            let mut tx_pos = 0usize;
            if !read {
                let preload = tx.len().min(BSC_FIFO_DEPTH);
                for &b in &tx[..preload] {
                    self.mmio.write32(FIFO, u32::from(b));
                }
                tx_pos = preload;
            }
            self.start(addr7, read);
            let mut rx_pos = 0usize;
            let mut polls = 0usize;
            loop {
                let s = self.mmio.read32(S);
                if s & S_CLKT != 0 {
                    return Err("bcm2711 bsc: clock stretch timeout");
                }
                if s & S_ERR != 0 {
                    return Err("bcm2711 bsc: target NAK");
                }
                let mut progressed = false;
                if read {
                    if s & S_RXD != 0 && rx_pos < rx.len() {
                        rx[rx_pos] = (self.mmio.read32(FIFO) & 0xFF) as u8;
                        rx_pos += 1;
                        progressed = true;
                    }
                } else if s & S_TXD != 0 && tx_pos < tx.len() {
                    self.mmio.write32(FIFO, u32::from(tx[tx_pos]));
                    tx_pos += 1;
                    progressed = true;
                }
                let bytes_done = if read { rx_pos == rx.len() } else { tx_pos == tx.len() };
                let hw_done = s & S_DONE != 0 && s & S_TA == 0;
                if hw_done {
                    if bytes_done {
                        return Ok(());
                    }
                    if !progressed {
                        return Err(if read {
                            "bcm2711 bsc: short read"
                        } else {
                            "bcm2711 bsc: short write"
                        });
                    }
                }
                polls += 1;
                if polls >= self.poll_limit {
                    return Err("bcm2711 bsc: transfer timeout");
                }
            }
        }

        pub fn write(&mut self, addr7: u8, data: &[u8]) -> Result<()> {
            Self::validate_addr(addr7)?;
            self.run(addr7, data, &mut [], false)
        }

        pub fn read(&mut self, addr7: u8, buf: &mut [u8]) -> Result<()> {
            Self::validate_addr(addr7)?;
            self.run(addr7, &[], buf, true)
        }

        pub fn write_read(&mut self, addr7: u8, tx: &[u8], rx: &mut [u8]) -> Result<()> {
            Self::validate_addr(addr7)?;
            if tx.is_empty() {
                return self.run(addr7, &[], rx, true);
            }
            if rx.is_empty() {
                return self.run(addr7, tx, &mut [], false);
            }
            self.run(addr7, tx, &mut [], false)?;
            self.run(addr7, &[], rx, true)
        }
    }
}

pub mod spi {
    use crate::Result;
    use crate::bcm2711_bus::Mmio32;

    pub const SPI0_BASE: usize = 0xFE20_4000;
    pub const SPI3_BASE: usize = 0xFE20_4600;
    pub const SPI4_BASE: usize = 0xFE20_4800;
    pub const SPI5_BASE: usize = 0xFE20_4A00;
    pub const SPI6_BASE: usize = 0xFE20_4C00;

    pub const CS: usize = 0x00;
    pub const FIFO: usize = 0x04;
    pub const CLK: usize = 0x08;
    pub const DLEN: usize = 0x0C;

    pub const CS_CS_MASK: u32 = 0x3;
    pub const CS_CPHA: u32 = 1 << 2;
    pub const CS_CPOL: u32 = 1 << 3;
    pub const CS_CLEAR_TX: u32 = 1 << 4;
    pub const CS_CLEAR_RX: u32 = 1 << 5;
    pub const CS_CLEAR: u32 = CS_CLEAR_TX | CS_CLEAR_RX;
    pub const CS_CSPOL: u32 = 1 << 6;
    pub const CS_TA: u32 = 1 << 7;
    pub const CS_REN: u32 = 1 << 12;
    pub const CS_DONE: u32 = 1 << 16;
    pub const CS_RXD: u32 = 1 << 17;
    pub const CS_TXD: u32 = 1 << 18;
    pub const CS_ADCS: u32 = 1 << 21;

    pub const SPI_FIFO_DEPTH: usize = 16;
    pub const SPI_MAX_POLLS: usize = 10_000;
    pub const SPI_MIN_CDIV: u16 = 2;
    pub const SPI_MAX_CDIV: u16 = 0xFFFE;

    pub fn spi_clock_divider(core_clk_hz: u32, spi_hz: u32) -> Result<u16> {
        if core_clk_hz == 0 || spi_hz == 0 {
            return Err("bcm2711 spi: zero clock rate");
        }
        let raw = u64::from(core_clk_hz).div_ceil(u64::from(spi_hz));
        let mut div = raw.max(u64::from(SPI_MIN_CDIV));
        if div & 1 != 0 {
            div += 1;
        }
        if div > u64::from(SPI_MAX_CDIV) {
            return Err("bcm2711 spi: divider out of range");
        }
        Ok(div as u16)
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct SpiMode {
        pub cpol: bool,
        pub cpha: bool,
    }

    impl SpiMode {
        pub const MODE0: Self = Self { cpol: false, cpha: false };
        pub const MODE1: Self = Self { cpol: false, cpha: true };
        pub const MODE2: Self = Self { cpol: true, cpha: false };
        pub const MODE3: Self = Self { cpol: true, cpha: true };

        pub const fn new(cpol: bool, cpha: bool) -> Self {
            Self { cpol, cpha }
        }

        pub const fn bits(self) -> u32 {
            let mut bits = 0;
            if self.cpha {
                bits |= CS_CPHA;
            }
            if self.cpol {
                bits |= CS_CPOL;
            }
            bits
        }
    }

    pub struct Spi<M: Mmio32> {
        mmio: M,
        poll_limit: usize,
    }

    impl<M: Mmio32> Spi<M> {
        pub const fn new(mmio: M) -> Self {
            Self { mmio, poll_limit: SPI_MAX_POLLS }
        }

        pub const fn with_poll_limit(mmio: M, poll_limit: usize) -> Self {
            Self { mmio, poll_limit }
        }

        pub fn set_poll_limit(&mut self, poll_limit: usize) {
            self.poll_limit = poll_limit;
        }

        pub fn set_clock(&mut self, core_clk_hz: u32, spi_hz: u32) -> Result<u16> {
            let cdiv = spi_clock_divider(core_clk_hz, spi_hz)?;
            self.mmio.write32(CLK, u32::from(cdiv));
            Ok(cdiv)
        }

        pub fn init(&mut self, core_clk_hz: u32, spi_hz: u32) -> Result<()> {
            self.set_clock(core_clk_hz, spi_hz)?;
            Ok(())
        }

        pub fn transfer(&mut self, cs: u8, tx: &[u8], rx: &mut [u8], mode: SpiMode) -> Result<()> {
            if cs > 1 {
                return Err("bcm2711 spi: chip select out of range");
            }
            let len = tx.len().max(rx.len());
            if len == 0 {
                return Ok(());
            }
            if len > u32::MAX as usize {
                return Err("bcm2711 spi: transfer too large");
            }
            let cfg = (u32::from(cs) & CS_CS_MASK) | mode.bits();
            self.mmio.write32(CS, cfg | CS_CLEAR);
            self.mmio.write32(DLEN, len as u32);
            self.mmio.write32(CS, cfg | CS_TA);
            let mut tx_pos = 0usize;
            let mut rx_pos = 0usize;
            let mut done = false;
            let mut polls = 0usize;
            loop {
                let s = self.mmio.read32(CS);
                if s & CS_DONE != 0 {
                    done = true;
                }
                if s & CS_TXD != 0 && tx_pos < len {
                    let b = tx.get(tx_pos).copied().unwrap_or(0);
                    self.mmio.write32(FIFO, u32::from(b));
                    tx_pos += 1;
                }
                if s & CS_RXD != 0 && rx_pos < len {
                    let v = self.mmio.read32(FIFO);
                    if let Some(slot) = rx.get_mut(rx_pos) {
                        *slot = (v & 0xFF) as u8;
                    }
                    rx_pos += 1;
                }
                if done && tx_pos == len && rx_pos == len {
                    break;
                }
                polls += 1;
                if polls >= self.poll_limit {
                    self.mmio.write32(CS, cfg);
                    return Err("bcm2711 spi: transfer timeout");
                }
            }
            self.mmio.write32(CS, cfg);
            Ok(())
        }
    }
}

pub mod dma {
    use crate::Result;

    pub const DMA_BASE: usize = 0xFE00_7000;
    pub const DMA4_BASE: usize = 0xFE00_7B00;
    pub const CHANNEL_STRIDE: usize = 0x100;
    pub const DMA_CHANNELS: usize = 7;
    pub const DMA4_CHANNELS: usize = 4;
    pub const DMA_MAX_POLLS: usize = 10_000;

    pub const CS_ACTIVE: u32 = 1 << 0;
    pub const CS_END: u32 = 1 << 1;
    pub const CS_INT: u32 = 1 << 2;
    pub const CS_DREQ: u32 = 1 << 3;
    pub const CS_PAUSED: u32 = 1 << 4;
    pub const CS_ERROR: u32 = 1 << 8;
    pub const CS_WAIT_FOR_OUTSTANDING_WRITES: u32 = 1 << 28;
    pub const CS_RESET: u32 = 1 << 31;
    pub const CB_ALIGN_MASK: u32 = !0x1F;

    pub fn channel_offset(ch: usize) -> Result<usize> {
        if ch >= DMA_CHANNELS {
            return Err("bcm2711 dma: channel out of range");
        }
        Ok(ch * CHANNEL_STRIDE)
    }

    pub fn dma4_channel_offset(ch: usize) -> Result<usize> {
        if ch >= DMA4_CHANNELS {
            return Err("bcm2711 dma4: channel out of range");
        }
        Ok(ch * CHANNEL_STRIDE)
    }

    pub fn legacy_channel_base(ch: usize) -> Result<usize> {
        Ok(DMA_BASE + channel_offset(ch)?)
    }

    pub fn dma4_channel_base(ch: usize) -> Result<usize> {
        Ok(DMA4_BASE + dma4_channel_offset(ch)?)
    }

    pub mod legacy {
        use super::{CB_ALIGN_MASK, CS_ACTIVE, CS_END, CS_ERROR, CS_INT, CS_RESET, DMA_MAX_POLLS};
        use crate::Result;
        use crate::bcm2711_bus::Mmio32;

        pub const CS: usize = 0x00;
        pub const CB: usize = 0x04;
        pub const DEBUG: usize = 0x08;
        pub const TI: usize = 0x0C;
        pub const SRC: usize = 0x10;
        pub const DST: usize = 0x14;
        pub const LEN: usize = 0x18;
        pub const STRIDE: usize = 0x1C;
        pub const NEXTCONBK: usize = 0x20;
        pub const CONBK: usize = 0x24;

        pub const TI_INTEN: u32 = 1 << 0;
        pub const TI_TDMODE: u32 = 1 << 1;
        pub const TI_WAIT_RESP: u32 = 1 << 3;
        pub const TI_DEST_INC: u32 = 1 << 4;
        pub const TI_DEST_WIDTH: u32 = 1 << 5;
        pub const TI_DEST_DREQ: u32 = 1 << 6;
        pub const TI_DEST_IGNORE: u32 = 1 << 7;
        pub const TI_SRC_INC: u32 = 1 << 8;
        pub const TI_SRC_WIDTH: u32 = 1 << 9;
        pub const TI_SRC_DREQ: u32 = 1 << 10;
        pub const TI_SRC_IGNORE: u32 = 1 << 11;
        pub const TI_BURST_LENGTH_SHIFT: u32 = 12;
        pub const TI_BURST_LENGTH_MASK: u32 = 0xF << 12;
        pub const TI_PERMAP_SHIFT: u32 = 16;
        pub const TI_PERMAP_MASK: u32 = 0x1F << 16;
        pub const TI_WAITS_SHIFT: u32 = 21;
        pub const TI_WAITS_MASK: u32 = 0xF << 21;
        pub const TI_NO_WIDE_BURSTS: u32 = 1 << 26;
        pub const TXFR_LEN_MASK: u32 = 0x3FFF_FFFF;

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct ControlBlock {
            pub ti: u32,
            pub src: u32,
            pub dst: u32,
            pub txfr_len: u32,
            pub stride: u32,
            pub nextconbk: u32,
        }

        impl ControlBlock {
            pub const WORDS: usize = 8;
            pub const SIZE: usize = 32;

            pub const fn new(
                ti: u32,
                src: u32,
                dst: u32,
                txfr_len: u32,
                stride: u32,
                nextconbk: u32,
            ) -> Self {
                Self { ti, src, dst, txfr_len, stride, nextconbk }
            }

            pub const fn to_words(self) -> [u32; Self::WORDS] {
                [self.ti, self.src, self.dst, self.txfr_len, self.stride, self.nextconbk, 0, 0]
            }

            pub const fn from_words(words: [u32; Self::WORDS]) -> Self {
                Self {
                    ti: words[0],
                    src: words[1],
                    dst: words[2],
                    txfr_len: words[3],
                    stride: words[4],
                    nextconbk: words[5],
                }
            }

            pub fn to_bytes(self) -> [u8; Self::SIZE] {
                let mut out = [0u8; Self::SIZE];
                for (i, word) in self.to_words().iter().enumerate() {
                    out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
                }
                out
            }

            pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
                if bytes.len() < Self::SIZE {
                    return Err("bcm2711 dma: short control block");
                }
                let mut words = [0u32; Self::WORDS];
                for (i, word) in words.iter_mut().enumerate() {
                    let b = &bytes[i * 4..i * 4 + 4];
                    *word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                }
                Ok(Self::from_words(words))
            }
        }

        pub struct Dma<M: Mmio32> {
            mmio: M,
            poll_limit: usize,
        }

        impl<M: Mmio32> Dma<M> {
            pub const fn new(mmio: M) -> Self {
                Self { mmio, poll_limit: DMA_MAX_POLLS }
            }

            pub const fn with_poll_limit(mmio: M, poll_limit: usize) -> Self {
                Self { mmio, poll_limit }
            }

            pub fn set_poll_limit(&mut self, poll_limit: usize) {
                self.poll_limit = poll_limit;
            }

            pub fn reset(&self, ch: usize) -> Result<()> {
                let base = super::legacy_channel_base(ch)?;
                self.mmio.write32(base + CS, CS_RESET);
                for _ in 0..self.poll_limit {
                    if self.mmio.read32(base + CS) & CS_RESET == 0 {
                        return Ok(());
                    }
                }
                Err("bcm2711 dma: channel reset timeout")
            }

            pub fn start(&self, ch: usize, cb_addr: u32) -> Result<()> {
                let base = super::legacy_channel_base(ch)?;
                self.mmio.write32(base + CB, cb_addr & CB_ALIGN_MASK);
                self.mmio.write32(base + CS, CS_ACTIVE);
                Ok(())
            }

            pub fn poll_complete(&self, ch: usize) -> Result<()> {
                let base = super::legacy_channel_base(ch)?;
                for _ in 0..self.poll_limit {
                    let cs = self.mmio.read32(base + CS);
                    if cs & CS_ERROR != 0 {
                        return Err("bcm2711 dma: channel error");
                    }
                    if cs & CS_ACTIVE == 0 && cs & (CS_END | CS_INT) != 0 {
                        return Ok(());
                    }
                }
                Err("bcm2711 dma: completion timeout")
            }

            pub fn irq_ack(&self, ch: usize) -> Result<()> {
                let base = super::legacy_channel_base(ch)?;
                self.mmio.write32(base + CS, CS_INT);
                Ok(())
            }

            pub fn status(&self, ch: usize) -> Result<u32> {
                let base = super::legacy_channel_base(ch)?;
                Ok(self.mmio.read32(base + CS))
            }
        }
    }

    pub mod dma4 {
        use super::{CS_ACTIVE, CS_END, CS_ERROR, CS_INT, CS_RESET, DMA_MAX_POLLS};
        use crate::Result;
        use crate::bcm2711_bus::Mmio32;

        pub const CS: usize = 0x00;
        pub const CB: usize = 0x04;
        pub const CB_HI: usize = 0x08;
        pub const DEBUG: usize = 0x0C;
        pub const TI: usize = 0x10;
        pub const SRC: usize = 0x14;
        pub const SRC_HI: usize = 0x18;
        pub const SRC_INFO: usize = SRC_HI;
        pub const DST: usize = 0x1C;
        pub const DST_HI: usize = 0x20;
        pub const DST_INFO: usize = DST_HI;
        pub const LEN: usize = 0x24;
        pub const NEXT_CB: usize = 0x28;
        pub const DEBUG2: usize = 0x2C;

        pub const ADDR_MASK_40: u64 = 0xFF_FFFF_FFFF;

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct ControlBlock {
            pub ti: u32,
            pub src_lo: u32,
            pub src_hi: u32,
            pub dst_lo: u32,
            pub dst_hi: u32,
            pub len: u32,
            pub next_cb: u32,
            pub reserved: u32,
        }

        impl ControlBlock {
            pub const WORDS: usize = 8;
            pub const SIZE: usize = 32;

            pub fn new(ti: u32, src: u64, dst: u64, len: u32, next_cb: u32) -> Result<Self> {
                if src & !ADDR_MASK_40 != 0 || dst & !ADDR_MASK_40 != 0 {
                    return Err("bcm2711 dma4: address exceeds 40 bits");
                }
                Ok(Self {
                    ti,
                    src_lo: src as u32,
                    src_hi: (src >> 32) as u32,
                    dst_lo: dst as u32,
                    dst_hi: (dst >> 32) as u32,
                    len,
                    next_cb,
                    reserved: 0,
                })
            }

            pub const fn src_addr(&self) -> u64 {
                (self.src_lo as u64) | ((self.src_hi as u64) << 32)
            }

            pub const fn dst_addr(&self) -> u64 {
                (self.dst_lo as u64) | ((self.dst_hi as u64) << 32)
            }

            pub const fn to_words(self) -> [u32; Self::WORDS] {
                [
                    self.ti,
                    self.src_lo,
                    self.src_hi,
                    self.dst_lo,
                    self.dst_hi,
                    self.len,
                    self.next_cb,
                    self.reserved,
                ]
            }

            pub const fn from_words(words: [u32; Self::WORDS]) -> Self {
                Self {
                    ti: words[0],
                    src_lo: words[1],
                    src_hi: words[2],
                    dst_lo: words[3],
                    dst_hi: words[4],
                    len: words[5],
                    next_cb: words[6],
                    reserved: words[7],
                }
            }

            pub fn to_bytes(self) -> [u8; Self::SIZE] {
                let mut out = [0u8; Self::SIZE];
                for (i, word) in self.to_words().iter().enumerate() {
                    out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
                }
                out
            }

            pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
                if bytes.len() < Self::SIZE {
                    return Err("bcm2711 dma4: short control block");
                }
                let mut words = [0u32; Self::WORDS];
                for (i, word) in words.iter_mut().enumerate() {
                    let b = &bytes[i * 4..i * 4 + 4];
                    *word = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                }
                Ok(Self::from_words(words))
            }
        }

        pub struct Dma4<M: Mmio32> {
            mmio: M,
            poll_limit: usize,
        }

        impl<M: Mmio32> Dma4<M> {
            pub const fn new(mmio: M) -> Self {
                Self { mmio, poll_limit: DMA_MAX_POLLS }
            }

            pub const fn with_poll_limit(mmio: M, poll_limit: usize) -> Self {
                Self { mmio, poll_limit }
            }

            pub fn set_poll_limit(&mut self, poll_limit: usize) {
                self.poll_limit = poll_limit;
            }

            pub fn reset(&self, ch: usize) -> Result<()> {
                let base = super::dma4_channel_base(ch)?;
                self.mmio.write32(base + CS, CS_RESET);
                for _ in 0..self.poll_limit {
                    if self.mmio.read32(base + CS) & CS_RESET == 0 {
                        return Ok(());
                    }
                }
                Err("bcm2711 dma4: channel reset timeout")
            }

            pub fn start(&self, ch: usize, cb_addr: u64) -> Result<()> {
                let base = super::dma4_channel_base(ch)?;
                let cb = cb_addr & !0x1Fu64;
                if cb & !ADDR_MASK_40 != 0 {
                    return Err("bcm2711 dma4: control block exceeds 40 bits");
                }
                self.mmio.write32(base + CB, cb as u32);
                self.mmio.write32(base + CB_HI, (cb >> 32) as u32);
                self.mmio.write32(base + CS, CS_ACTIVE);
                Ok(())
            }

            pub fn poll_complete(&self, ch: usize) -> Result<()> {
                let base = super::dma4_channel_base(ch)?;
                for _ in 0..self.poll_limit {
                    let cs = self.mmio.read32(base + CS);
                    if cs & CS_ERROR != 0 {
                        return Err("bcm2711 dma4: channel error");
                    }
                    if cs & CS_ACTIVE == 0 && cs & (CS_END | CS_INT) != 0 {
                        return Ok(());
                    }
                }
                Err("bcm2711 dma4: completion timeout")
            }

            pub fn irq_ack(&self, ch: usize) -> Result<()> {
                let base = super::dma4_channel_base(ch)?;
                self.mmio.write32(base + CS, CS_INT);
                Ok(())
            }

            pub fn status(&self, ch: usize) -> Result<u32> {
                let base = super::dma4_channel_base(ch)?;
                Ok(self.mmio.read32(base + CS))
            }
        }
    }

    pub use dma4::Dma4;
    pub use legacy::Dma;
}

pub use bsc::Bsc;
pub use dma::{Dma, Dma4};
pub use spi::{Spi, SpiMode};
