//! Mock Mmio32 tests for BCM2711 aux peripherals and mailbox property tags.

use core::cell::{Cell, RefCell};
use std::collections::VecDeque;

use crate::bcm2711_aux::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockMmio {
    regs: RefCell<[u32; 64]>,
    log: RefCell<Vec<Op>>,
    fifo: RefCell<VecDeque<u32>>,
    fifo_count_override: Cell<Option<u32>>,
    rng_fifo_mode: Cell<bool>,
}

impl MockMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new([0; 64]),
            log: RefCell::new(Vec::new()),
            fifo: RefCell::new(VecDeque::new()),
            fifo_count_override: Cell::new(None),
            rng_fifo_mode: Cell::new(false),
        }
    }

    fn new_rng() -> Self {
        let mock = Self::new();
        mock.rng_fifo_mode.set(true);
        mock
    }

    fn with_reg(off: usize, val: u32) -> Self {
        let mock = Self::new();
        mock.set_reg(off, val);
        mock
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.regs.borrow_mut()[off / 4] = val;
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow()[off / 4]
    }

    fn push_fifo(&self, words: &[u32]) {
        self.fifo.borrow_mut().extend(words.iter().copied());
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        if self.rng_fifo_mode.get() {
            if off == RNG_FIFO_COUNT {
                if let Some(v) = self.fifo_count_override.get() {
                    return v;
                }
                return self.fifo.borrow().len() as u32;
            }
            if off == RNG_FIFO_DATA {
                return self.fifo.borrow_mut().pop_front().unwrap_or(0);
            }
        }
        self.regs.borrow()[off / 4]
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        self.regs.borrow_mut()[off / 4] = val;
    }
}

// ---------------------------------------------------------------------------
// GPIO
// ---------------------------------------------------------------------------

#[test]
fn gpio_fsel_shifts_rmw_and_pin_fn() {
    let mock = MockMmio::new();
    for i in 0..6 {
        mock.set_reg(GPFSEL0 + i * 4, 0xEAEA_EAEA);
    }
    let gpio = Gpio::new(&mock);

    assert_eq!(PinFn::INPUT.bits(), 0);
    assert_eq!(PinFn::OUTPUT.bits(), 1);
    assert_eq!(PinFn::ALT5.bits(), 2);
    assert_eq!(PinFn::ALT4.bits(), 3);
    assert_eq!(PinFn::ALT0.bits(), 4);
    assert_eq!(PinFn::ALT1.bits(), 5);
    assert_eq!(PinFn::ALT2.bits(), 6);
    assert_eq!(PinFn::ALT3.bits(), 7);
    assert!(PinFn::new(8).is_err());
    assert_eq!(PinFn::new(7), Ok(PinFn::ALT3));

    let cases = [
        (0, PinFn::OUTPUT),
        (4, PinFn::ALT0),
        (9, PinFn::ALT5),
        (10, PinFn::ALT1),
        (19, PinFn::ALT2),
        (20, PinFn::INPUT),
        (31, PinFn::ALT3),
        (32, PinFn::ALT4),
        (39, PinFn::OUTPUT),
        (40, PinFn::ALT0),
        (53, PinFn::ALT5),
        (57, PinFn::ALT2),
    ];
    for (pin, func) in cases {
        let reg = GPFSEL0 + (pin / 10) * 4;
        let shift = ((pin % 10) * 3) as u32;
        let before = mock.reg(reg);
        let expected = (before & !(0x7u32 << shift)) | (u32::from(func.bits()) << shift);
        mock.clear_log();
        gpio.set_fn(pin, func).unwrap();
        assert_eq!(mock.reg(reg), expected, "pin {pin}");
        assert_eq!(mock.log(), vec![Op::Read(reg), Op::Write(reg, expected),], "pin {pin}");
        assert_eq!(gpio.get_fn(pin).unwrap(), func, "pin {pin}");
        // Neighboring field in the same register must be untouched.
        if pin % 10 != 9 {
            let next_shift = shift + 3;
            assert_eq!(
                (mock.reg(reg) >> next_shift) & 0x7,
                (before >> next_shift) & 0x7,
                "neighbor of pin {pin}"
            );
        }
    }

    assert_eq!(gpio.get_fn(57).unwrap(), PinFn::ALT2);
    assert_eq!((mock.reg(GPFSEL0 + 20) >> 21) & 0x7, u32::from(PinFn::ALT2.bits()));
}

#[test]
fn gpio_pull_rmw_and_register_math() {
    for i in 0..4 {
        let mock = MockMmio::with_reg(GPIO_PUP_PDN_CNTRL_REG0 + i * 4, 0xAAAA_AAAA);
        let gpio = Gpio::new(&mock);
        let pins: &[usize] = match i {
            0 => &[0, 1, 7, 15],
            1 => &[16, 17, 31],
            2 => &[32, 33, 47],
            _ => &[48, 53, 57],
        };
        for &pin in pins {
            assert_eq!(pin / 16, i);
            let reg = GPIO_PUP_PDN_CNTRL_REG0 + i * 4;
            let shift = ((pin % 16) * 2) as u32;
            for pull in [PinPull::None, PinPull::PullUp, PinPull::PullDown] {
                let before = mock.reg(reg);
                let mask = 0x3u32 << shift;
                let expected = (before & !mask) | (pull.bits() << shift);
                mock.clear_log();
                gpio.set_pull(pin, pull).unwrap();
                assert_eq!(mock.reg(reg), expected, "pin {pin} {pull:?}");
                assert_eq!(
                    mock.log(),
                    vec![Op::Read(reg), Op::Write(reg, expected),],
                    "pin {pin} {pull:?}"
                );
                assert_eq!(gpio.get_pull(pin).unwrap(), pull, "pin {pin}");
                // Check that every other 2-bit field in the register is preserved.
                for field in 0..16u32 {
                    if field != shift / 2 {
                        let fshift = field * 2;
                        assert_eq!(
                            (mock.reg(reg) >> fshift) & 0x3,
                            (before >> fshift) & 0x3,
                            "reg {i} field {field} after pin {pin}"
                        );
                    }
                }
            }
        }
    }

    assert_eq!(PinPull::None.bits(), 0);
    assert_eq!(PinPull::PullUp.bits(), 1);
    assert_eq!(PinPull::PullDown.bits(), 2);

    let mock = MockMmio::with_reg(GPIO_PUP_PDN_CNTRL_REG0 + 12, 0x3u32 << 18);
    let gpio = Gpio::new(&mock);
    assert!(gpio.get_pull(57).is_err());
}

#[test]
fn gpio_bank_set_clear_level_and_invalid_pins() {
    let mock = MockMmio::new();
    let gpio = Gpio::new(&mock);

    let set_cases = [
        (0usize, GPSET0, 1u32),
        (31, GPSET0, 1 << 31),
        (32, GPSET0 + 4, 1),
        (53, GPSET0 + 4, 1 << 21),
        (57, GPSET0 + 4, 1 << 25),
    ];
    for (pin, reg, bit) in set_cases {
        mock.clear_log();
        gpio.set(pin).unwrap();
        assert_eq!(mock.log(), vec![Op::Write(reg, bit)], "set pin {pin}");
    }

    let clear_cases = [
        (0usize, GPCLR0, 1u32),
        (31, GPCLR0, 1 << 31),
        (32, GPCLR0 + 4, 1),
        (53, GPCLR0 + 4, 1 << 21),
        (57, GPCLR0 + 4, 1 << 25),
    ];
    for (pin, reg, bit) in clear_cases {
        mock.clear_log();
        gpio.clear(pin).unwrap();
        assert_eq!(mock.log(), vec![Op::Write(reg, bit)], "clear pin {pin}");
    }

    mock.set_reg(GPLEV0, 1 << 1 | 1 << 31);
    mock.set_reg(GPLEV0 + 4, 1 << 0 | 1 << 25);
    assert!(gpio.get(1).unwrap());
    assert!(gpio.get(31).unwrap());
    assert!(!gpio.get(0).unwrap());
    mock.clear_log();
    assert!(gpio.get(32).unwrap());
    assert_eq!(mock.log(), vec![Op::Read(GPLEV0 + 4)]);
    assert!(!gpio.get(33).unwrap());
    assert!(gpio.get(57).unwrap());
    assert!(!gpio.get(56).unwrap());

    for bad in [58usize, 59, 64, usize::MAX] {
        mock.clear_log();
        assert!(gpio.set(bad).is_err());
        assert!(gpio.clear(bad).is_err());
        assert!(gpio.get(bad).is_err());
        assert!(gpio.set_fn(bad, PinFn::OUTPUT).is_err());
        assert!(gpio.get_fn(bad).is_err());
        assert!(gpio.set_pull(bad, PinPull::PullUp).is_err());
        assert!(gpio.get_pull(bad).is_err());
        assert!(mock.log().is_empty(), "no MMIO for invalid pin {bad}");
    }
}

// ---------------------------------------------------------------------------
// RNG200
// ---------------------------------------------------------------------------

#[test]
fn rng_init_sets_enable_preserving_ctrl_bits() {
    let mock = MockMmio::with_reg(RNG_CTRL, 0x0400);
    let mut rng = Rng200::new(&mock);
    rng.rng_init();
    assert_eq!(mock.reg(RNG_CTRL), 0x0401);
    assert_eq!(mock.log(), vec![Op::Read(RNG_CTRL), Op::Write(RNG_CTRL, 0x0401)]);

    let mock = MockMmio::new();
    mock.set_reg(RNG_CTRL, 0);
    let mut rng = Rng200::new(&mock);
    rng.rng_init();
    assert_eq!(mock.reg(RNG_CTRL), RNG_CTRL_ENABLE);
}

#[test]
fn rng_fill_little_endian_and_partial_tail() {
    let mock = MockMmio::new_rng();
    mock.push_fifo(&[0x0102_0304, 0x0506_0708, 0x090A_0B0C]);
    let mut rng = Rng200::new(&mock);
    rng.rng_init();
    mock.clear_log();

    let mut out = [0u8; 10];
    rng.rng_fill(&mut out).unwrap();
    assert_eq!(out, [0x04, 0x03, 0x02, 0x01, 0x08, 0x07, 0x06, 0x05, 0x0C, 0x0B]);
    assert!(mock.fifo.borrow().is_empty());
    assert_eq!(
        mock.log(),
        vec![
            Op::Read(RNG_FIFO_COUNT),
            Op::Read(RNG_FIFO_DATA),
            Op::Read(RNG_FIFO_COUNT),
            Op::Read(RNG_FIFO_DATA),
            Op::Read(RNG_FIFO_COUNT),
            Op::Read(RNG_FIFO_DATA),
        ]
    );

    mock.clear_log();
    rng.rng_fill(&mut []).unwrap();
    assert!(mock.log().is_empty());

    mock.push_fifo(&[0xDEAD_BEEF]);
    assert_eq!(rng.rng_u32().unwrap(), 0xDEAD_BEEF);
}

#[test]
fn rng_fill_timeout_when_fifo_empty() {
    let mock = MockMmio::new_rng();
    let mut rng = Rng200::new(&mock);
    let mut out = [0u8; 4];
    assert!(rng.rng_fill(&mut out).is_err());
    let log = mock.log();
    assert_eq!(log.len(), RNG_MAX_POLLS);
    assert!(log.iter().all(|op| *op == Op::Read(RNG_FIFO_COUNT)));

    // High bits of FIFO_COUNT must be ignored: low byte zero means empty.
    let mock = MockMmio::new_rng();
    mock.fifo_count_override.set(Some(0xFFFF_FF00));
    let mut rng = Rng200::new(&mock);
    assert!(rng.rng_u32().is_err());
    assert_eq!(mock.log().len(), RNG_MAX_POLLS);

    // Timeout mid-transfer after consuming one word.
    let mock = MockMmio::new_rng();
    mock.push_fifo(&[0x1122_3344]);
    let mut rng = Rng200::new(&mock);
    let mut out = [0u8; 8];
    assert!(rng.rng_fill(&mut out).is_err());
    assert_eq!(&out[..4], &[0x44, 0x33, 0x22, 0x11]);
    assert_eq!(&out[4..], &[0, 0, 0, 0]);
}

// ---------------------------------------------------------------------------
// PM watchdog / reboot
// ---------------------------------------------------------------------------

#[test]
fn pm_wdog_set_kick_remaining_and_invalid_ticks() {
    let mock = MockMmio::new();
    let pm = PmWatchdog::new(&mock);

    pm.pm_wdog_set(0x12345).unwrap();
    assert_eq!(mock.log(), vec![Op::Write(PM_WDOG, PM_PASSWORD | 0x12345)]);
    assert_eq!(mock.reg(PM_WDOG) >> 24, 0x5A);

    mock.clear_log();
    pm.pm_wdog_kick(PM_WDOG_MAX_TICKS).unwrap();
    assert_eq!(mock.reg(PM_WDOG), 0x5A0F_FFFF);
    assert_eq!(mock.log(), vec![Op::Write(PM_WDOG, 0x5A0F_FFFF)]);

    mock.clear_log();
    assert!(pm.pm_wdog_set(PM_WDOG_MAX_TICKS + 1).is_err());
    assert!(pm.pm_wdog_kick(0xFFFF_FFFF).is_err());
    assert!(mock.log().is_empty());

    mock.set_reg(PM_WDOG, 0xAB0F_1234);
    mock.clear_log();
    assert_eq!(pm.pm_wdog_remaining(), 0x000F_1234);
    assert_eq!(mock.log(), vec![Op::Read(PM_WDOG)]);
}

#[test]
fn pm_wdog_disarm_exact_writes_and_rmw() {
    let old_rstc = 0xAA12_345F;
    let mock = MockMmio::with_reg(PM_RSTC, old_rstc);
    let pm = PmWatchdog::new(&mock);
    pm.pm_wdog_disarm();

    let expected_rstc = PM_PASSWORD | (old_rstc & !(0xFF00_0000 | PM_RSTC_WRCFG_MASK));
    assert_eq!(expected_rstc, 0x5A12_344F);
    assert_eq!(
        mock.log(),
        vec![Op::Write(PM_WDOG, PM_PASSWORD), Op::Read(PM_RSTC), Op::Write(PM_RSTC, expected_rstc),]
    );
    assert_eq!(mock.reg(PM_RSTC) & PM_RSTC_WRCFG_MASK, 0);
    assert_eq!(mock.reg(PM_RSTC) & !(0xFF00_0000 | PM_RSTC_WRCFG_MASK), 0x0012_344F);

    // With no prior RSTC state the only bits are password and zeroed WRCFG.
    let mock = MockMmio::new();
    let pm = PmWatchdog::new(&mock);
    pm.pm_wdog_disarm();
    assert_eq!(mock.reg(PM_RSTC), PM_PASSWORD);
}

#[test]
fn pm_reboot_exact_writes_and_rmw() {
    let old_rstc = 0x7F00_0055;
    let mock = MockMmio::with_reg(PM_RSTC, old_rstc);
    let pm = PmWatchdog::new(&mock);
    pm.pm_reboot();

    let expected_rstc =
        PM_PASSWORD | (old_rstc & !(0xFF00_0000 | PM_RSTC_WRCFG_MASK)) | PM_RSTC_WRCFG_FULL_RESET;
    assert_eq!(expected_rstc, 0x5A00_0065);
    assert_eq!(
        mock.log(),
        vec![
            Op::Write(PM_WDOG, PM_PASSWORD | PM_REBOOT_TICKS),
            Op::Read(PM_RSTC),
            Op::Write(PM_RSTC, expected_rstc),
        ]
    );
    assert_eq!(mock.reg(PM_WDOG), 0x5A00_000A);
    assert_eq!(mock.reg(PM_RSTC) & PM_RSTC_WRCFG_MASK, PM_RSTC_WRCFG_FULL_RESET);

    let mock = MockMmio::new();
    let pm = PmWatchdog::new(&mock);
    pm.pm_reboot();
    assert_eq!(
        mock.log(),
        vec![
            Op::Write(PM_WDOG, 0x5A00_000A),
            Op::Read(PM_RSTC),
            Op::Write(PM_RSTC, PM_PASSWORD | PM_RSTC_WRCFG_FULL_RESET),
        ]
    );
}

// ---------------------------------------------------------------------------
// Mailbox framebuffer
// ---------------------------------------------------------------------------

#[test]
fn framebuffer_request_exact_layout() {
    let mut buf = [0xDEAD_BEEFu32; 39];
    let bytes = build_framebuffer_request(&mut buf, 1024, 768, 32).unwrap();
    let expected = [
        124,
        0, // size, request
        0x0004_8003,
        8,
        8,
        1024,
        768, // SetPhysSize
        0x0004_8004,
        8,
        8,
        1024,
        768, // SetVirtSize
        0x0004_8005,
        4,
        4,
        32, // SetDepth
        0x0004_8009,
        8,
        8,
        0,
        0, // SetVirtualOffset
        0x0004_0001,
        8,
        4,
        0,
        0, // AllocateBuffer (alignment request, base/size response)
        0x0004_0008,
        4,
        0,
        0, // GetPitch
        0, // end tag
    ];
    assert_eq!(bytes, 124);
    assert_eq!(bytes, expected.len() * 4);
    assert_eq!(&buf[..expected.len()], &expected);
    assert_eq!(buf[expected.len()], 0xDEAD_BEEF);
    assert_eq!(buf[expected.len() + 1], 0xDEAD_BEEF);

    let mut small = [0u32; 30];
    assert!(build_framebuffer_request(&mut small, 1024, 768, 32).is_err());
    let mut ok_buf = [0u32; 31];
    assert!(build_framebuffer_request(&mut ok_buf, 0, 768, 32).is_err());
    assert!(build_framebuffer_request(&mut ok_buf, 1024, 0, 32).is_err());
    assert!(build_framebuffer_request(&mut ok_buf, 1024, 768, 0).is_err());
}

fn framebuffer_response() -> [u32; 31] {
    let mut buf = [0u32; 31];
    build_framebuffer_request(&mut buf, 1024, 768, 32).unwrap();
    buf[1] = MBOX_RESPONSE_BIT;
    buf[4] = 0x8000_0008;
    buf[9] = 0x8000_0008;
    buf[14] = 0x8000_0004;
    buf[18] = 0x8000_0008;
    buf[23] = 0x8000_0008;
    buf[24] = 0xFC00_0000; // VC bus alias + 0x3C00_0000
    buf[25] = 0x0080_0000;
    buf[28] = 0x8000_0004;
    buf[29] = 4096;
    buf
}

#[test]
fn framebuffer_response_parse_and_alias_strip() {
    let mut buf = framebuffer_response();
    let info = parse_framebuffer_response(&buf).unwrap();
    assert_eq!(
        info,
        FbInfo {
            phys_addr: 0x3C00_0000,
            size: 0x0080_0000,
            pitch: 4096,
            width: 1024,
            height: 768,
            depth: 32,
        }
    );

    buf[24] = 0xD123_4567;
    let info = parse_framebuffer_response(&buf).unwrap();
    assert_eq!(info.phys_addr, 0x1123_4567);

    // Trailing capacity beyond total size is ignored.
    let mut bigger = [0u32; 36];
    bigger[..31].copy_from_slice(&buf);
    assert_eq!(parse_framebuffer_response(&bigger).unwrap().phys_addr, 0x1123_4567);
}

#[test]
fn framebuffer_response_rejects_failures_truncation_and_missing_tags() {
    assert!(parse_framebuffer_response(&[]).is_err());
    assert!(parse_framebuffer_response(&[120, MBOX_RESPONSE_BIT]).is_err());

    let valid = framebuffer_response();
    assert!(parse_framebuffer_response(&valid).is_ok());

    // Header request code without response bit.
    let mut b = valid;
    b[1] = 0;
    assert!(parse_framebuffer_response(&b).is_err());

    // Invalid total size values.
    let mut b = valid;
    b[0] = 0;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[0] = 121;
    assert!(parse_framebuffer_response(&b).is_err());

    // Tag failure (bit 31 clear).
    let mut b = valid;
    b[4] = 8;
    assert!(parse_framebuffer_response(&b).is_err());

    // Short tag response length.
    let mut b = valid;
    b[23] = 0x8000_0004;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[28] = 0x8000_0000;
    assert!(parse_framebuffer_response(&b).is_err());

    // Response length larger than value buffer size.
    let mut b = valid;
    b[23] = 0x8000_000C;
    assert!(parse_framebuffer_response(&b).is_err());

    // Slice shorter than total size.
    assert!(parse_framebuffer_response(&valid[..20]).is_err());

    // Total size cuts off end tag or a tag payload.
    let mut b = valid;
    b[0] = 120;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[0] = 116;
    assert!(parse_framebuffer_response(&b).is_err());

    // Missing tags (renamed to unknown ids so padding is skipped cleanly).
    let mut b = valid;
    b[2] = 0x0004_9999;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[7] = 0x0004_9999;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[12] = 0x0004_9999;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[21] = 0x0004_9999;
    assert!(parse_framebuffer_response(&b).is_err());
    let mut b = valid;
    b[26] = 0x0004_9999;
    assert!(parse_framebuffer_response(&b).is_err());

    // Missing end tag (nonzero trailing word) and truncated tag header.
    let mut b = valid;
    b[30] = 0x1234_5678;
    assert!(parse_framebuffer_response(&b).is_err());
}

// ---------------------------------------------------------------------------
// Mailbox property builder padding
// ---------------------------------------------------------------------------

#[test]
fn property_builder_padding_and_errors() {
    let mut buf = [0xAAAA_AAAAu32; 8];
    let mut b = PropertyBuilder::new(&mut buf).unwrap();
    b.push_tag(0x1234_5678, 5, 5, &[0x1122_3344, 0x5566_7788]).unwrap();
    let bytes = b.finish().unwrap();
    assert_eq!(bytes, 32);
    assert_eq!(buf, [32, 0, 0x1234_5678, 5, 5, 0x1122_3344, 0x0000_0088, 0,]);

    let mut buf = [0u32; 4];
    let mut b = PropertyBuilder::new(&mut buf).unwrap();
    assert!(b.push_tag(0x1, 4, 4, &[1]).is_err()); // needs 6 words
    assert!(b.push_tag(0x1, 4, 8, &[1]).is_err()); // request > value
    assert!(b.push_tag(0x1, 4, 4, &[1, 2]).is_err()); // payload mismatch
    assert!(b.push_tag(0x1, 8, 0, &[0]).is_err()); // payload mismatch

    assert!(PropertyBuilder::new(&mut [0u32; 2]).is_err());

    // Value size 0 with no payload fits, followed by end tag.
    let mut buf = [0xFFFF_FFFFu32; 6];
    let mut b = PropertyBuilder::new(&mut buf).unwrap();
    b.push_tag(0xABCD, 0, 0, &[]).unwrap();
    assert_eq!(b.finish().unwrap(), 24);
    assert_eq!(&buf[..6], &[24, 0, 0xABCD, 0, 0, 0]);
}

// ---------------------------------------------------------------------------
// Mailbox board queries
// ---------------------------------------------------------------------------

#[test]
fn board_mac_request_and_response() {
    let mut req = [0xDEAD_BEEFu32; 9];
    let bytes = build_board_mac_request(&mut req).unwrap();
    assert_eq!(bytes, 32);
    assert_eq!(&req[..8], &[32, 0, 0x0001_0003, 8, 0, 0, 0, 0]);
    assert_eq!(req[8], 0xDEAD_BEEF);

    let resp =
        [32, MBOX_RESPONSE_BIT, TAG_GET_BOARD_MAC, 8, 0x8000_0008, 0x4433_2211, 0x0000_6655, 0];
    assert_eq!(parse_board_mac_response(&resp).unwrap(), [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);

    let mut short_len = resp;
    short_len[4] = 0x8000_0006;
    assert_eq!(parse_board_mac_response(&short_len).unwrap(), [0x11, 0x22, 0x33, 0x44, 0x55, 0x66]);

    let mut too_short = resp;
    too_short[4] = 0x8000_0002;
    assert!(parse_board_mac_response(&too_short).is_err());

    let mut failed = resp;
    failed[4] = 8;
    assert!(parse_board_mac_response(&failed).is_err());

    let mut missing = resp;
    missing[2] = 0x0001_9999;
    assert!(parse_board_mac_response(&missing).is_err());
}

#[test]
fn clock_rate_request_and_response() {
    let mut req = [0xDEAD_BEEFu32; 8];
    let bytes = build_clock_rate_request(&mut req, 3).unwrap();
    assert_eq!(bytes, 28);
    assert_eq!(&req[..7], &[28, 0, 0x0003_0002, 4, 4, 3, 0]);
    assert_eq!(req[7], 0xDEAD_BEEF);

    let resp = [28, MBOX_RESPONSE_BIT, TAG_GET_CLOCK_RATE, 4, 0x8000_0004, 1_500_000_000, 0];
    assert_eq!(parse_clock_rate_response(&resp).unwrap(), 1_500_000_000);

    let mut failed = resp;
    failed[4] = 4;
    assert!(parse_clock_rate_response(&failed).is_err());

    let mut missing = resp;
    missing[2] = 0x0003_9999;
    assert!(parse_clock_rate_response(&missing).is_err());
}

#[test]
fn set_power_state_request_and_response() {
    let mut req = [0xDEAD_BEEFu32; 9];
    let bytes = build_set_power_state_request(&mut req, 3, 1).unwrap();
    assert_eq!(bytes, 32);
    assert_eq!(&req[..8], &[32, 0, 0x0002_8001, 8, 8, 3, 1, 0]);
    assert_eq!(req[8], 0xDEAD_BEEF);

    let bytes = build_set_power_state_request(&mut req, 3, 0).unwrap();
    assert_eq!(bytes, 32);
    assert_eq!(&req[..8], &[32, 0, 0x0002_8001, 8, 8, 3, 0, 0]);

    assert!(build_set_power_state_request(&mut req, 3, 2).is_err());

    let resp = [32, MBOX_RESPONSE_BIT, TAG_SET_POWER_STATE, 8, 0x8000_0008, 3, 1, 0];
    parse_set_power_state_response(&resp).unwrap();

    let mut failed = resp;
    failed[4] = 8;
    assert!(parse_set_power_state_response(&failed).is_err());

    let mut missing = resp;
    missing[2] = 0x0002_9999;
    assert!(parse_set_power_state_response(&missing).is_err());
}

#[test]
fn set_gpio_state_request_and_response() {
    let mut req = [0xDEAD_BEEFu32; 9];
    let bytes = build_set_gpio_state_request(&mut req, 128 + 1, 0).unwrap();
    assert_eq!(bytes, 32);
    assert_eq!(&req[..8], &[32, 0, 0x0003_8041, 8, 0, 129, 0, 0]);
    assert_eq!(req[8], 0xDEAD_BEEF);

    let bytes = build_set_gpio_state_request(&mut req, 128 + 1, 1).unwrap();
    assert_eq!(bytes, 32);
    assert_eq!(&req[..8], &[32, 0, 0x0003_8041, 8, 0, 129, 1, 0]);
    assert!(build_set_gpio_state_request(&mut req, 129, 2).is_err());

    let resp = [32, MBOX_RESPONSE_BIT, TAG_SET_GPIO_STATE, 8, 0x8000_0008, 0, 1, 0];
    parse_set_gpio_state_response(&resp).unwrap();
    let mut failed = resp;
    failed[4] = 0;
    assert!(parse_set_gpio_state_response(&failed).is_err());
    let mut missing = resp;
    missing[2] = 0x0003_9999;
    assert!(parse_set_gpio_state_response(&missing).is_err());

    let mut cfg = [0u32; 12];
    let cfg_bytes = build_set_gpio_config_request(&mut cfg, 129, 1, 0, 0, 0, 1).unwrap();
    assert_eq!(cfg_bytes, 48);
    assert_eq!(&cfg[..12], &[48, 0, TAG_SET_GPIO_CONFIG, 24, 0, 129, 1, 0, 0, 0, 1, 0]);
    let cfg_resp = [48, MBOX_RESPONSE_BIT, TAG_SET_GPIO_CONFIG, 24, 0x8000_0004, 0, 1, 0, 0, 0, 1, 0];
    parse_set_gpio_config_response(&cfg_resp).unwrap();
}

#[test]
fn notify_xhci_reset_exact_encoding() {
    let mut buf = [0xDEAD_BEEFu32; 8];
    let bytes = build_notify_xhci_reset(&mut buf).unwrap();
    assert_eq!(bytes, 28);
    assert_eq!(&buf[..7], &[28, 0, 0x0003_0058, 4, 4, 0, 0]);
    assert_eq!(buf[7], 0xDEAD_BEEF);

    let mut small = [0u32; 6];
    assert!(build_notify_xhci_reset(&mut small).is_err());
}
