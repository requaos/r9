//! Mock PlicRegs tests for the shared RISC-V PLIC driver.

use core::cell::RefCell;
use std::collections::BTreeMap;

use crate::plic::{
    DEFAULT_MAX_HARTS, MAX_HARTS, MAX_IRQ, Plic, PlicRegs, m_context, s_context,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockPlic {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<Op>>,
}

impl MockPlic {
    fn new() -> Self {
        Self { regs: RefCell::new(BTreeMap::new()), log: RefCell::new(Vec::new()) }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }
}

impl PlicRegs for MockPlic {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        self.get(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        self.regs.borrow_mut().insert(off, val);
    }
}

const K1_IRQS: [(u32, usize, usize, u32, u32); 6] = [
    // irq, priority offset, pending offset, enable word, enable bit index
    (42, 0xA8, 0x1004, 1, 10),
    (58, 0xE8, 0x1004, 1, 26),
    (131, 0x20C, 0x1010, 4, 3),
    (133, 0x214, 0x1010, 4, 5),
    (142, 0x238, 0x1010, 4, 14),
    (143, 0x23C, 0x1010, 4, 15),
];

#[test]
fn k1_irq_register_offsets() {
    let harts = 0..8usize;
    let m: Vec<usize> = harts.clone().map(m_context).collect();
    let s: Vec<usize> = harts.map(s_context).collect();
    assert_eq!(m, [0, 2, 4, 6, 8, 10, 12, 14]);
    assert_eq!(s, [1, 3, 5, 7, 9, 11, 13, 15]);

    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();
    assert_eq!(plic.max_irq(), 159);
    assert_eq!(plic.max_harts(), DEFAULT_MAX_HARTS);
    assert_eq!(plic.context_count(), 16);

    for (irq, prio_off, pend_off, word, bit) in K1_IRQS {
        mock.clear_log();
        plic.set_priority(irq, 3).unwrap();
        assert_eq!(mock.log(), vec![Op::Write(prio_off, 3)]);
        assert_eq!(mock.get(prio_off), 3);

        mock.set(pend_off, 1u32 << bit);
        mock.clear_log();
        assert!(plic.is_pending(irq).unwrap());
        assert_eq!(mock.log(), vec![Op::Read(pend_off)]);
        mock.set(pend_off, !(1u32 << bit));
        assert!(!plic.is_pending(irq).unwrap());

        for ctx in [1usize, 15usize] {
            let en_off = 0x2000 + 0x80 * ctx + 4 * word as usize;
            let mask = 1u32 << bit;
            mock.clear_log();
            plic.enable_irq(ctx, irq).unwrap();
            assert_eq!(mock.log(), vec![Op::Read(en_off), Op::Write(en_off, mask)]);
            assert_eq!(mock.get(en_off), mask);

            mock.clear_log();
            plic.disable_irq(ctx, irq).unwrap();
            assert_eq!(mock.log(), vec![Op::Read(en_off), Op::Write(en_off, 0)]);
            assert_eq!(mock.get(en_off), 0);
        }
    }
}

#[test]
fn exact_k1_enable_offsets_for_harts() {
    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();

    // Hart 0 S-mode (ctx 1).
    plic.enable_irq(s_context(0), 42).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2084, 1 << 10)));
    mock.clear_log();
    plic.enable_irq(s_context(0), 58).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2084, (1 << 10) | (1 << 26))));
    mock.clear_log();
    plic.enable_irq(s_context(0), 131).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2090, 1 << 3)));
    mock.clear_log();
    plic.enable_irq(s_context(0), 133).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2090, (1 << 3) | (1 << 5))));
    mock.clear_log();
    plic.enable_irq(s_context(0), 142).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2090, (1 << 3) | (1 << 5) | (1 << 14))));
    mock.clear_log();
    plic.enable_irq(s_context(0), 143).unwrap();
    assert_eq!(
        mock.log().last(),
        Some(&Op::Write(0x2090, (1 << 3) | (1 << 5) | (1 << 14) | (1 << 15)))
    );

    // Hart 7 S-mode (ctx 15).
    mock.clear_log();
    plic.enable_irq(s_context(7), 42).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2784, 1 << 10)));
    mock.clear_log();
    plic.enable_irq(s_context(7), 143).unwrap();
    assert_eq!(mock.log().last(), Some(&Op::Write(0x2790, 1 << 15)));
}

#[test]
fn enable_disable_rmw_preserves_sibling_bits() {
    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();
    let ctx = s_context(1);
    let base = 0x2000 + 0x80 * ctx + 4;
    mock.set(base, 1 << 26);

    plic.enable_irq(ctx, 42).unwrap();
    assert_eq!(mock.get(base), (1 << 26) | (1 << 10));
    assert_eq!(mock.log(), vec![Op::Read(base), Op::Write(base, (1 << 26) | (1 << 10))]);

    mock.clear_log();
    plic.disable_irq(ctx, 42).unwrap();
    assert_eq!(mock.get(base), 1 << 26);
    assert_eq!(mock.log(), vec![Op::Read(base), Op::Write(base, 1 << 26)]);

    mock.clear_log();
    plic.disable_irq(ctx, 58).unwrap();
    assert_eq!(mock.get(base), 0);
    assert_eq!(mock.log(), vec![Op::Read(base), Op::Write(base, 0)]);

    // Unrelated word and context remain untouched.
    let other = 0x2000 + 0x80 * ctx + 4 * 4;
    mock.set(other, 0xDEAD_BEEF);
    plic.enable_irq(ctx, 131).unwrap();
    assert_eq!(mock.get(other), 0xDEAD_BEEF | (1 << 3));
    assert_eq!(mock.get(0x2000 + 0x80 * s_context(2) + 4 * 4), 0);
}

#[test]
fn claim_and_complete_offsets_and_values() {
    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();

    for (hart, ctx) in (0..8usize).map(|h| (h, s_context(h))) {
        let claim_off = 0x20_0000 + 0x1000 * ctx + 4;
        assert_eq!(claim_off, 0x201004 + 0x2000 * hart);
        mock.set(claim_off, 0);
        mock.clear_log();
        assert_eq!(plic.claim(ctx).unwrap(), None);
        assert_eq!(mock.log(), vec![Op::Read(claim_off)]);

        mock.set(claim_off, 42);
        mock.clear_log();
        assert_eq!(plic.claim(ctx).unwrap(), Some(42));
        assert_eq!(mock.log(), vec![Op::Read(claim_off)]);

        mock.clear_log();
        plic.complete(ctx, 42).unwrap();
        assert_eq!(mock.log(), vec![Op::Write(claim_off, 42)]);
        assert_eq!(mock.get(claim_off), 42);
    }
    assert_eq!(plic.claim(1).unwrap(), Some(42));
}

#[test]
fn set_threshold_offsets() {
    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();
    for hart in 0..8usize {
        let ctx = s_context(hart);
        let thr_off = 0x201000 + 0x2000 * hart;
        assert_eq!(thr_off, 0x20_0000 + 0x1000 * ctx);
        mock.clear_log();
        plic.set_threshold(ctx, 5).unwrap();
        assert_eq!(mock.log(), vec![Op::Write(thr_off, 5)]);
        assert_eq!(mock.get(thr_off), 5);
    }
    assert_eq!(0x201000 + 0x2000 * 7, 0x20F000);
}

#[test]
fn init_hart_clears_enable_words_and_threshold() {
    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();
    let ctx = s_context(1);
    let enable_base = 0x2000 + 0x80 * ctx;
    for word in 0..6usize {
        mock.set(enable_base + 4 * word, 0xFFFF_FFFF);
    }
    mock.set(0x20_0000 + 0x1000 * ctx, 7);

    mock.clear_log();
    plic.init_hart(ctx, 159).unwrap();
    let expected: Vec<Op> = (0..5)
        .map(|word| Op::Write(enable_base + 4 * word, 0))
        .chain(core::iter::once(Op::Write(0x203000, 0)))
        .collect();
    assert_eq!(mock.log(), expected);
    for word in 0..6usize {
        let expected_val = if word < 5 { 0 } else { 0xFFFF_FFFF };
        assert_eq!(mock.get(enable_base + 4 * word), expected_val);
    }
    assert_eq!(mock.get(0x203000), 0);

    mock.clear_log();
    assert!(plic.init_hart(ctx, 0).is_err());
    assert!(plic.init_hart(ctx, 160).is_err());
    assert!(plic.init_hart(16, 159).is_err());
    assert!(mock.log().is_empty());
}

#[test]
fn out_of_range_irq_and_ctx_rejected() {
    let mock = MockPlic::new();
    let plic = Plic::new(&mock, 159).unwrap();
    for bad in [0u32, 160, 1023, u32::MAX] {
        assert!(plic.set_priority(bad, 1).is_err());
        assert!(plic.enable_irq(1, bad).is_err());
        assert!(plic.disable_irq(1, bad).is_err());
        assert!(plic.is_pending(bad).is_err());
        assert!(plic.complete(1, bad).is_err());
    }
    mock.clear_log();
    assert!(plic.set_priority(0, 1).is_err());
    assert!(plic.enable_irq(0, 0).is_err());
    assert!(plic.disable_irq(0, 160).is_err());
    assert!(plic.is_pending(160).is_err());
    assert!(plic.complete(0, 0).is_err());
    assert!(mock.log().is_empty());

    for bad_ctx in [16usize, 17, usize::MAX] {
        assert!(plic.enable_irq(bad_ctx, 42).is_err());
        assert!(plic.disable_irq(bad_ctx, 42).is_err());
        assert!(plic.set_threshold(bad_ctx, 1).is_err());
        assert!(plic.claim(bad_ctx).is_err());
        assert!(plic.complete(bad_ctx, 42).is_err());
        assert!(plic.init_hart(bad_ctx, 159).is_err());
    }
    assert!(mock.log().is_empty());

    // Max IRQ 159 itself is valid.
    plic.set_priority(159, 1).unwrap();
    plic.enable_irq(s_context(7), 159).unwrap();
    plic.complete(s_context(7), 159).unwrap();
}

#[test]
fn constructor_bounds_validation() {
    let mock = MockPlic::new();
    assert!(Plic::new(&mock, 0).is_err());
    assert!(Plic::new(&mock, MAX_IRQ + 1).is_err());
    assert!(Plic::new(&mock, u32::MAX).is_err());
    assert!(Plic::new(&mock, MAX_IRQ).is_ok());

    assert!(Plic::with_harts(&mock, 159, 0).is_err());
    assert!(Plic::with_harts(&mock, 159, MAX_HARTS + 1).is_err());
    let small = Plic::with_harts(&mock, 32, 2).unwrap();
    assert_eq!(small.context_count(), 4);
    assert!(small.enable_irq(4, 1).is_err());
    small.enable_irq(3, 32).unwrap();
}
