//! Parameterized MMIO 16550-compatible UART driver (standard, DesignWare APB, XScale/PXA).

use crate::Result;

pub const REG_RBR_THR_DLL: usize = 0;
pub const REG_IER_DLM: usize = 1;
pub const REG_IIR_FCR: usize = 2;
pub const REG_LCR: usize = 3;
pub const REG_MCR: usize = 4;
pub const REG_LSR: usize = 5;
pub const REG_MSR: usize = 6;
pub const REG_SCR: usize = 7;
pub const REG_USR: usize = 0x1F;

pub const LCR_DLAB: u32 = 0x80;
pub const LCR_8N1: u32 = 0x03;
pub const FCR_ENABLE: u32 = 0x01;
pub const FCR_CLEAR_RX: u32 = 0x02;
pub const FCR_CLEAR_TX: u32 = 0x04;
pub const IER_RDI: u32 = 0x01;
pub const IER_UUE: u32 = 0x40;
pub const LSR_DR: u32 = 0x01;
pub const LSR_THRE: u32 = 0x20;
pub const IIR_NO_INT: u32 = 0x01;
pub const IIR_THRE: u32 = 0x02;
pub const IIR_RDA: u32 = 0x04;
pub const IIR_RLS: u32 = 0x06;
pub const IIR_BUSY_DETECT: u32 = 0x07;
pub const IIR_TIMEOUT: u32 = 0x0C;

const IIR_MASK: u32 = 0x0F;
const USR_NOT_BUSY: u32 = 0x01;
const POLL_LIMIT: usize = 100_000;
const MAX_IRQ_ROUNDS: usize = 16;
const MAX_DRAIN: usize = 1024;

pub trait UartIo {
    fn read_reg(&self, reg_index: usize) -> u32;
    fn write_reg(&self, reg_index: usize, val: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UartKind {
    Standard16550,
    DesignWareApb,
    XScalePxa,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UartConfig {
    pub kind: UartKind,
    pub clock_hz: Option<u32>,
    pub baud: u32,
    pub preserve_baud: bool,
}

pub struct Uart16550<'a, I: UartIo> {
    io: &'a I,
    cfg: UartConfig,
}

impl<'a, I: UartIo> Uart16550<'a, I> {
    pub fn new(io: &'a I, cfg: UartConfig) -> Self {
        Self { io, cfg }
    }

    pub fn config(&self) -> UartConfig {
        self.cfg
    }

    fn divisor(cfg: UartConfig) -> Result<Option<u16>> {
        if cfg.baud == 0 {
            return Err("invalid baud");
        }
        if cfg.preserve_baud {
            return Ok(None);
        }
        let Some(clock) = cfg.clock_hz else {
            return Ok(None);
        };
        if clock == 0 {
            return Err("invalid clock");
        }
        let baud = u64::from(cfg.baud);
        let div = (u64::from(clock) + 8 * baud) / (16 * baud);
        Ok(Some(div.clamp(1, 0xFFFF) as u16))
    }

    fn wait_not_busy(&self) -> Result<()> {
        for _ in 0..POLL_LIMIT {
            if self.io.read_reg(REG_USR) & USR_NOT_BUSY != 0 {
                return Ok(());
            }
        }
        Err("uart busy timeout")
    }

    fn write_lcr(&self, val: u32) -> Result<()> {
        if self.cfg.kind == UartKind::DesignWareApb {
            self.wait_not_busy()?;
        }
        self.io.write_reg(REG_LCR, val);
        Ok(())
    }

    fn update_ier(&self, f: impl FnOnce(u32) -> u32) {
        let mut ier = f(self.io.read_reg(REG_IER_DLM));
        if self.cfg.kind == UartKind::XScalePxa {
            ier |= IER_UUE;
        }
        self.io.write_reg(REG_IER_DLM, ier);
    }

    pub fn init(&self) -> Result<()> {
        let divisor = Self::divisor(self.cfg)?;
        if let Some(d) = divisor {
            self.write_lcr(LCR_DLAB)?;
            self.io.write_reg(REG_RBR_THR_DLL, u32::from(d & 0xFF));
            self.io.write_reg(REG_IER_DLM, u32::from(d >> 8));
        }
        self.write_lcr(LCR_8N1)?;
        self.io.write_reg(REG_IIR_FCR, FCR_ENABLE | FCR_CLEAR_RX | FCR_CLEAR_TX);
        self.update_ier(|ier| ier | IER_RDI);
        Ok(())
    }

    pub fn set_rx_irq(&self, enabled: bool) -> Result<()> {
        self.update_ier(|ier| if enabled { ier | IER_RDI } else { ier & !IER_RDI });
        Ok(())
    }

    pub fn enable_irq(&self) -> Result<()> {
        self.set_rx_irq(true)
    }

    pub fn disable_irq(&self) -> Result<()> {
        self.set_rx_irq(false)
    }

    pub fn putb(&self, b: u8) -> Result<()> {
        for _ in 0..POLL_LIMIT {
            if self.io.read_reg(REG_LSR) & LSR_THRE != 0 {
                self.io.write_reg(REG_RBR_THR_DLL, u32::from(b));
                return Ok(());
            }
        }
        Err("uart tx timeout")
    }

    pub fn try_getb(&self) -> Option<u8> {
        if self.io.read_reg(REG_LSR) & LSR_DR == 0 {
            return None;
        }
        Some((self.io.read_reg(REG_RBR_THR_DLL) & 0xFF) as u8)
    }

    pub fn handle_irq<F: FnMut(u8)>(&self, mut on_byte: F) {
        for _ in 0..MAX_IRQ_ROUNDS {
            let iir = self.io.read_reg(REG_IIR_FCR) & IIR_MASK;
            if iir == IIR_BUSY_DETECT {
                self.io.read_reg(REG_USR);
                return;
            }
            if iir == IIR_RLS {
                self.io.read_reg(REG_LSR);
            }
            let mut any = false;
            for _ in 0..MAX_DRAIN {
                if self.io.read_reg(REG_LSR) & LSR_DR == 0 {
                    break;
                }
                let b = (self.io.read_reg(REG_RBR_THR_DLL) & 0xFF) as u8;
                on_byte(b);
                any = true;
            }
            if !any {
                break;
            }
        }
    }
}
