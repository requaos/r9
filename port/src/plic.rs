//! Standard RISC-V PLIC driver (`sifive,plic-1.0.0`).
//!
//! Each hart owns two contexts: M-mode at `2 * hart` and S-mode at
//! `2 * hart + 1`. Default capacity is 8 harts (16 contexts), matching
//! SpacemiT K1 and QEMU `virt` with 8 harts.

use crate::Result;

pub const PRIORITY_BASE: usize = 0x0000;
pub const PENDING_BASE: usize = 0x1000;
pub const ENABLE_BASE: usize = 0x2000;
pub const ENABLE_STRIDE: usize = 0x80;
pub const CONTEXT_BASE: usize = 0x20_0000;
pub const CONTEXT_STRIDE: usize = 0x1000;
pub const CLAIM_OFFSET: usize = 4;
pub const MAX_IRQ: u32 = 1023;
pub const DEFAULT_MAX_HARTS: usize = 8;
pub const MAX_HARTS: usize = 16;

pub trait PlicRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub const fn m_context(hart_id: usize) -> usize {
    2 * hart_id
}

pub const fn s_context(hart_id: usize) -> usize {
    2 * hart_id + 1
}

const fn priority_offset(irq: u32) -> usize {
    PRIORITY_BASE + 4 * irq as usize
}

const fn pending_offset(irq: u32) -> usize {
    PENDING_BASE + 4 * (irq / 32) as usize
}

const fn enable_word_offset(ctx: usize, word: u32) -> usize {
    ENABLE_BASE + ENABLE_STRIDE * ctx + 4 * word as usize
}

const fn enable_offset(ctx: usize, irq: u32) -> usize {
    enable_word_offset(ctx, irq / 32)
}

const fn threshold_offset(ctx: usize) -> usize {
    CONTEXT_BASE + CONTEXT_STRIDE * ctx
}

const fn claim_offset(ctx: usize) -> usize {
    CONTEXT_BASE + CONTEXT_STRIDE * ctx + CLAIM_OFFSET
}

pub struct Plic<'a, R: PlicRegs> {
    regs: &'a R,
    max_irq: u32,
    max_harts: usize,
}

impl<'a, R: PlicRegs> Plic<'a, R> {
    pub fn new(regs: &'a R, max_irq: u32) -> Result<Self> {
        Self::with_harts(regs, max_irq, DEFAULT_MAX_HARTS)
    }

    pub fn with_harts(regs: &'a R, max_irq: u32, max_harts: usize) -> Result<Self> {
        if max_irq == 0 || max_irq > MAX_IRQ {
            return Err("invalid plic max_irq");
        }
        if max_harts == 0 || max_harts > MAX_HARTS {
            return Err("invalid plic max_harts");
        }
        Ok(Self { regs, max_irq, max_harts })
    }

    pub fn max_irq(&self) -> u32 {
        self.max_irq
    }

    pub fn max_harts(&self) -> usize {
        self.max_harts
    }

    pub fn context_count(&self) -> usize {
        2 * self.max_harts
    }

    fn check_irq(&self, irq: u32) -> Result<()> {
        if irq == 0 || irq > self.max_irq {
            return Err("plic irq out of range");
        }
        Ok(())
    }

    fn check_ctx(&self, ctx: usize) -> Result<()> {
        if ctx >= self.context_count() {
            return Err("plic context out of range");
        }
        Ok(())
    }

    pub fn init_hart(&self, ctx: usize, max_irq: u32) -> Result<()> {
        self.check_ctx(ctx)?;
        if max_irq == 0 || max_irq > self.max_irq {
            return Err("plic irq out of range");
        }
        for word in 0..=max_irq / 32 {
            self.regs.write32(enable_word_offset(ctx, word), 0);
        }
        self.regs.write32(threshold_offset(ctx), 0);
        Ok(())
    }

    pub fn set_priority(&self, irq: u32, prio: u32) -> Result<()> {
        self.check_irq(irq)?;
        self.regs.write32(priority_offset(irq), prio);
        Ok(())
    }

    pub fn enable_irq(&self, ctx: usize, irq: u32) -> Result<()> {
        self.check_ctx(ctx)?;
        self.check_irq(irq)?;
        let off = enable_offset(ctx, irq);
        let bit = 1u32 << (irq % 32);
        self.regs.write32(off, self.regs.read32(off) | bit);
        Ok(())
    }

    pub fn disable_irq(&self, ctx: usize, irq: u32) -> Result<()> {
        self.check_ctx(ctx)?;
        self.check_irq(irq)?;
        let off = enable_offset(ctx, irq);
        let bit = 1u32 << (irq % 32);
        self.regs.write32(off, self.regs.read32(off) & !bit);
        Ok(())
    }

    pub fn is_pending(&self, irq: u32) -> Result<bool> {
        self.check_irq(irq)?;
        let word = self.regs.read32(pending_offset(irq));
        Ok(word & (1u32 << (irq % 32)) != 0)
    }

    pub fn set_threshold(&self, ctx: usize, prio: u32) -> Result<()> {
        self.check_ctx(ctx)?;
        self.regs.write32(threshold_offset(ctx), prio);
        Ok(())
    }

    pub fn claim(&self, ctx: usize) -> Result<Option<u32>> {
        self.check_ctx(ctx)?;
        let irq = self.regs.read32(claim_offset(ctx));
        Ok((irq != 0).then_some(irq))
    }

    pub fn complete(&self, ctx: usize, irq: u32) -> Result<()> {
        self.check_ctx(ctx)?;
        self.check_irq(irq)?;
        self.regs.write32(claim_offset(ctx), irq);
        Ok(())
    }
}
