//! Mock Mmio32 tests for K1 I2C, ONIE TLV EEPROM parser, and PMIC helper.

use core::cell::{Cell, RefCell};
use std::collections::VecDeque;

use crate::k1_aux::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockK1Mmio {
    regs: RefCell<[u32; 32]>,
    log: RefCell<Vec<Op>>,
    tx: RefCell<Vec<u8>>,
    rx: RefCell<VecDeque<u8>>,
    read_mode: Cell<bool>,
    nak: Cell<bool>,
    inject_error: Cell<u32>,
    stall: Cell<bool>,
    scl_clocks: Cell<u32>,
    prev_ibmr: Cell<u32>,
}

impl MockK1Mmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new([0; 32]),
            log: RefCell::new(Vec::new()),
            tx: RefCell::new(Vec::new()),
            rx: RefCell::new(VecDeque::new()),
            read_mode: Cell::new(false),
            nak: Cell::new(false),
            inject_error: Cell::new(0),
            stall: Cell::new(false),
            scl_clocks: Cell::new(0),
            prev_ibmr: Cell::new(0),
        }
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.regs.borrow_mut()[off / 4] = val;
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow()[off / 4]
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }

    fn tx_bytes(&self) -> Vec<u8> {
        self.tx.borrow().clone()
    }

    fn clear_tx(&self) {
        self.tx.borrow_mut().clear();
    }

    fn queue_rx(&self, bytes: &[u8]) {
        self.rx.borrow_mut().extend(bytes.iter().copied());
    }

    fn set_nak(&self, nak: bool) {
        self.nak.set(nak);
    }

    fn inject_error(&self, bits: u32) {
        self.inject_error.set(bits);
    }

    fn set_stall(&self, stall: bool) {
        self.stall.set(stall);
    }

    fn on_icr_write(&self, val: u32) {
        if val & ICR_UR != 0 {
            self.set_reg(REG_ISR, 0);
            return;
        }
        if val & ICR_RSTREQ != 0 {
            let isr = self.reg(REG_ISR) & !(ISR_UB | ISR_IBB);
            self.set_reg(REG_ISR, isr);
            return;
        }
        if val & ICR_TB == 0 {
            return;
        }
        let mut isr = self.reg(REG_ISR) & !(ISR_ITE | ISR_IRF | ISR_ACKNAK);
        if self.stall.get() {
            self.set_reg(REG_ISR, isr);
            return;
        }
        let injected = self.inject_error.get();
        if injected != 0 {
            isr |= injected;
            self.set_reg(REG_ISR, isr);
            return;
        }
        if val & ICR_START != 0 {
            let idbr = self.reg(REG_IDBR) & 0xFF;
            self.read_mode.set(idbr & 1 != 0);
            if self.nak.get() {
                isr |= ISR_ACKNAK | ISR_ITE;
            } else {
                isr |= ISR_ITE | ISR_IBB;
                if idbr & 1 == 0 {
                    self.tx.borrow_mut().push(idbr as u8);
                }
            }
        } else if val & ICR_STOP != 0 {
            isr |= ISR_MSD | ISR_ITE;
            isr &= !ISR_IBB;
        } else if self.read_mode.get() {
            let b = self.rx.borrow_mut().pop_front().unwrap_or(0);
            self.set_reg(REG_IDBR, u32::from(b));
            isr |= ISR_IRF;
        } else {
            let b = (self.reg(REG_IDBR) & 0xFF) as u8;
            if self.nak.get() {
                isr |= ISR_ACKNAK | ISR_ITE;
            } else {
                self.tx.borrow_mut().push(b);
                isr |= ISR_ITE;
            }
        }
        self.set_reg(REG_ISR, isr);
    }

    fn on_ibmr_write(&self, val: u32) {
        let rising = val & IBMR_SCL != 0 && self.prev_ibmr.get() & IBMR_SCL == 0;
        self.prev_ibmr.set(val);
        if rising {
            let clocks = self.scl_clocks.get() + 1;
            self.scl_clocks.set(clocks);
            if clocks >= 9 {
                let isr = self.reg(REG_ISR) & !(ISR_UB | ISR_IBB);
                self.set_reg(REG_ISR, isr);
            }
        }
    }
}

impl Mmio32 for MockK1Mmio {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        self.reg(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        self.set_reg(off, val);
        match off {
            REG_ICR => self.on_icr_write(val),
            REG_IBMR => self.on_ibmr_write(val),
            _ => {}
        }
    }
}

fn finalize_tlvs(raw_tlvs: &[u8]) -> Vec<u8> {
    let total_len = (3 + raw_tlvs.len()) as u16;
    let mut out = Vec::new();
    out.extend_from_slice(ONIE_TLV_MAGIC);
    out.push(ONIE_TLV_VERSION);
    out.extend_from_slice(&total_len.to_be_bytes());
    out.extend_from_slice(raw_tlvs);
    let crc = crc32_ieee(&out);
    out.push(ONIE_TLV_TYPE_CRC32);
    out.push(4);
    out.extend_from_slice(&crc.to_be_bytes());
    out
}

fn build_tlv_bytes(tlvs: &[(u8, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for &(ty, val) in tlvs {
        body.push(ty);
        body.push(val.len() as u8);
        body.extend_from_slice(val);
    }
    finalize_tlvs(&body)
}

const TEST_MAC: [u8; 6] = [0x00, 0x11, 0x22, 0x33, 0xFF, 0xFF];

fn valid_fixture() -> Vec<u8> {
    let num = 2u16.to_be_bytes();
    build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
        (ONIE_TLV_TYPE_PRODUCT_NAME, b"Orange Pi RV2"),
    ])
}

#[test]
fn crc32_known_vectors() {
    assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
    assert_eq!(crc32_ieee(b""), 0);
    assert_eq!(crc32_ieee(&[0u8; 32]), 0x190A_55AD);
}

#[test]
fn i2c_divider_standard_and_fast_math() {
    assert_eq!(standard_divider(50_000_000, 100_000), Ok(246));
    assert_eq!(fast_divider(50_000_000, 400_000), Ok(57));
    assert_eq!(compute_ilcr(50_000_000, 100_000), Ok(246));
    assert_eq!(compute_ilcr(50_000_000, 400_000), Ok(57 << 9));
    let fast = compute_ilcr(50_000_000, 101_000).unwrap();
    assert_eq!(fast & ILCR_SLV_MASK, 0);
    assert_ne!(fast & ILCR_FLV_MASK, 0);

    assert!(standard_divider(0, 100_000).is_err());
    assert!(standard_divider(50_000_000, 0).is_err());
    assert!(standard_divider(700_000, 100_000).is_err());
    assert!(fast_divider(900_000, 100_000).is_err());
    assert!(standard_divider(u32::MAX, 100_000).is_err());
    assert!(compute_ilcr(50_000_000, 500_000).is_err());
    assert!(compute_ilcr(0, 100_000).is_err());
}

#[test]
fn i2c_init_writes_iwcr_ircr_and_enables() {
    let io = MockK1Mmio::new();
    io.set_reg(REG_IRCR, 0x55);
    let i2c = K1I2c::new(&io);
    i2c.init(50_000_000, 400_000).unwrap();
    let log = io.log();
    assert!(log.contains(&Op::Write(REG_ICR, ICR_UR)));
    assert!(log.contains(&Op::Write(REG_IRCR, 0x55 | IRCR_SDA_GLITCH_NOFIX)));
    assert!(log.contains(&Op::Write(REG_IWCR, IWCR_INIT)));
    assert_eq!(IWCR_INIT, 10 | (1 << 5) | (5 << 10));
    assert!(log.contains(&Op::Write(REG_ILCR, 57 << 9)));
    let last_icr = log.iter().rev().find_map(|op| match op {
        Op::Write(REG_ICR, v) => Some(*v),
        _ => None,
    });
    assert_eq!(last_icr, Some(ICR_IUE | ICR_SCLE));
    assert_eq!(io.reg(REG_IRCR), 0xD5);
    assert_eq!(io.reg(REG_IWCR), IWCR_INIT);
    assert_eq!(io.reg(REG_ILCR), 57 << 9);

    let io_std = MockK1Mmio::new();
    let i2c_std = K1I2c::new(&io_std);
    i2c_std.init(50_000_000, 100_000).unwrap();
    assert_eq!(io_std.reg(REG_ILCR), 0xF6);
    let log_std = io_std.log();
    let ur = log_std.iter().position(|op| *op == Op::Write(REG_ICR, ICR_UR)).unwrap();
    let ilcr = log_std
        .iter()
        .position(|op| *op == Op::Write(REG_ILCR, 0xF6))
        .unwrap();
    assert!(ur < ilcr);
}

#[test]
fn i2c_init_rejects_bad_clock_config() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    assert_eq!(i2c.init(50_000_000, 0), Err("i2c invalid clock"));
    assert_eq!(i2c.init(0, 100_000), Err("i2c invalid clock"));
    assert_eq!(i2c.init(50_000_000, 1_000_000), Err("i2c scl out of range"));
    assert!(io.log().is_empty());
}

#[test]
fn i2c_bus_busy_timeout_and_recovery() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    i2c.init(50_000_000, 400_000).unwrap();
    io.set_reg(REG_ISR, ISR_UB | ISR_IBB);
    assert_eq!(i2c.wait_idle(), Err("i2c bus busy timeout"));

    io.clear_log();
    i2c.recover_bus().unwrap();
    let log = io.log();
    let ibmr: Vec<u32> = log
        .iter()
        .filter_map(|op| match op {
            Op::Write(REG_IBMR, val) => Some(*val),
            _ => None,
        })
        .collect();
    assert_eq!(ibmr.len(), 21);
    for pair in ibmr[..18].chunks(2) {
        assert_eq!(pair, [IBMR_SDA, IBMR_SDA | IBMR_SCL]);
    }
    assert_eq!(&ibmr[18..], &[0, IBMR_SCL, IBMR_SDA | IBMR_SCL]);
    assert!(log.contains(&Op::Write(REG_ICR, ICR_RSTREQ)));
    assert!(log.contains(&Op::Write(REG_IRCR, IRCR_SDA_GLITCH_NOFIX)));
    let last_icr = log.iter().rev().find_map(|op| match op {
        Op::Write(REG_ICR, v) => Some(*v),
        _ => None,
    });
    assert_eq!(last_icr, Some(ICR_IUE | ICR_SCLE));
    assert!(log.contains(&Op::Write(REG_IRCR, 0)));
    assert_eq!(io.reg(REG_ILCR), 57 << 9);
    assert_eq!(io.reg(REG_IWCR), IWCR_INIT);
    assert_eq!(io.reg(REG_IRCR) & IRCR_SDA_GLITCH_NOFIX, IRCR_SDA_GLITCH_NOFIX);
    i2c.wait_idle().unwrap();
}

#[test]
fn i2c_write_bytes_pio_sequence() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    i2c.write_bytes(0x50, &[0x00, 0xAA, 0x55]).unwrap();
    assert_eq!(io.tx_bytes(), vec![0xA0, 0x00, 0xAA, 0x55]);
    let log = io.log();
    assert_eq!(log.first(), Some(&Op::Read(REG_ISR)));
    assert!(log.contains(&Op::Write(REG_ICR, ICR_IUE | ICR_SCLE | ICR_START | ICR_TB)));
    assert!(log.contains(&Op::Write(REG_ICR, ICR_IUE | ICR_SCLE | ICR_STOP | ICR_TB)));
    let starts = log
        .iter()
        .filter(|op| matches!(op, Op::Write(REG_ICR, v) if *v & ICR_START != 0))
        .count();
    let stops = log
        .iter()
        .filter(|op| matches!(op, Op::Write(REG_ICR, v) if *v & ICR_STOP != 0))
        .count();
    assert_eq!(starts, 1);
    assert_eq!(stops, 1);

    io.clear_log();
    io.clear_tx();
    i2c.write_reg(0x50, 0x10, 0x42).unwrap();
    assert_eq!(io.tx_bytes(), vec![0xA0, 0x10, 0x42]);
    assert!(io.log().contains(&Op::Read(REG_ISR)));

    io.clear_tx();
    i2c.write_bytes(0x50, &[]).unwrap();
    assert_eq!(io.tx_bytes(), vec![0xA0]);
}

#[test]
fn i2c_read_reg_bytes_write_then_read() {
    let io = MockK1Mmio::new();
    io.queue_rx(&[0x12, 0x34, 0x56]);
    let i2c = K1I2c::new(&io);
    let mut buf = [0u8; 3];
    i2c.read_reg_bytes(0x41, 0x10, &mut buf).unwrap();
    assert_eq!(buf, [0x12, 0x34, 0x56]);
    assert_eq!(io.tx_bytes(), vec![0x82, 0x10]);
    let log = io.log();
    assert!(log.contains(&Op::Write(REG_IDBR, 0x82)));
    assert!(log.contains(&Op::Write(REG_IDBR, 0x83)));
    let starts = log
        .iter()
        .filter(|op| matches!(op, Op::Write(REG_ICR, v) if *v & ICR_START != 0))
        .count();
    assert_eq!(starts, 2);
    let data_triggers: Vec<u32> = log
        .iter()
        .filter_map(|op| match op {
            Op::Write(REG_ICR, v) if *v & ICR_TB != 0 && *v & ICR_START == 0 && *v & ICR_STOP == 0 => {
                Some(*v)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        data_triggers,
        vec![
            ICR_IUE | ICR_SCLE | ICR_TB,
            ICR_IUE | ICR_SCLE | ICR_TB,
            ICR_IUE | ICR_SCLE | ICR_TB,
            ICR_IUE | ICR_SCLE | ICR_TB | ICR_ACKNAK,
        ]
    );

    io.clear_tx();
    io.queue_rx(&[0x7E]);
    assert_eq!(i2c.read_reg(0x41, 0x02), Ok(0x7E));
    assert_eq!(io.tx_bytes(), vec![0x82, 0x02]);

    io.clear_tx();
    io.queue_rx(&[0xDE, 0xAD]);
    let mut eeprom = [0u8; 2];
    i2c.read_eeprom(&mut eeprom).unwrap();
    assert_eq!(eeprom, [0xDE, 0xAD]);
    assert_eq!(io.tx_bytes(), vec![0xA0, 0x00]);
}

#[test]
fn i2c_nak_and_bus_error_handling() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    io.set_nak(true);
    assert_eq!(i2c.write_bytes(0x50, &[0x01]), Err("i2c nak"));
    let mut one = [0u8; 1];
    assert_eq!(i2c.read_reg_bytes(0x50, 0x00, &mut one), Err("i2c nak"));
    assert_eq!(i2c.write_reg(0x50, 0x00, 0x01), Err("i2c nak"));

    for bits in [ISR_BED, ISR_ALD, ISR_RXOV] {
        let io_err = MockK1Mmio::new();
        io_err.inject_error(bits);
        let i2c_err = K1I2c::new(&io_err);
        assert_eq!(i2c_err.write_bytes(0x50, &[0x01]), Err("i2c bus error"));
        let mut b = [0u8; 1];
        assert_eq!(i2c_err.read_reg_bytes(0x50, 0x00, &mut b), Err("i2c bus error"));
    }
}

#[test]
fn i2c_poll_timeout_and_addr_validation() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    assert_eq!(i2c.write_bytes(0x80, &[0x00]), Err("i2c addr out of range"));
    let mut buf = [0u8; 1];
    assert_eq!(i2c.read_reg_bytes(0x80, 0x00, &mut buf), Err("i2c addr out of range"));
    assert_eq!(i2c.read_reg(0xFF, 0x00), Err("i2c addr out of range"));
    assert!(io.log().is_empty());

    io.set_stall(true);
    assert_eq!(i2c.write_bytes(0x50, &[0x01]), Err("i2c timeout"));
    assert!(io.log().len() > 100);
}

#[test]
fn onie_tlv_valid_fixture_and_padded_eeprom() {
    let fixture = valid_fixture();
    let total = u16::from_be_bytes([fixture[9], fixture[10]]);
    assert_eq!(usize::from(total), fixture.len() - 8 - 6);
    assert_eq!(usize::from(total), 3 + 8 + 4 + (2 + 13));
    let tlv = OnieTlv::parse(&fixture).unwrap();
    assert_eq!(tlv.base_mac, TEST_MAC);
    assert_eq!(tlv.num_macs, 2);
    assert_eq!(tlv.product_name.as_deref(), Some("Orange Pi RV2"));

    let mut padded = fixture.clone();
    padded.resize(256, 0xFF);
    assert_eq!(OnieTlv::parse(&padded).unwrap(), tlv);

    let num = 2u16.to_be_bytes();
    let no_product = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
    ]);
    let parsed = OnieTlv::parse(&no_product).unwrap();
    assert_eq!(parsed.num_macs, 2);
    assert_eq!(parsed.product_name, None);
}

#[test]
fn onie_tlv_crc_mismatch_rejected() {
    let fixture = valid_fixture();
    let mut bad_payload = fixture.clone();
    bad_payload[13] ^= 0xFF;
    assert_eq!(OnieTlv::parse(&bad_payload), Err("tlv crc mismatch"));
    let mut bad_crc = fixture.clone();
    let last = bad_crc.len() - 1;
    bad_crc[last] ^= 0x01;
    assert_eq!(OnieTlv::parse(&bad_crc), Err("tlv crc mismatch"));
}

#[test]
fn onie_tlv_truncated_and_bad_header_rejected() {
    let fixture = valid_fixture();
    assert_eq!(OnieTlv::parse(&fixture[..fixture.len() - 1]).err(), Some("tlv truncated"));
    assert_eq!(OnieTlv::parse(b"TlvInfo\0").err(), Some("tlv truncated"));

    let mut bad_magic = fixture.clone();
    bad_magic[0] = b'X';
    assert_eq!(OnieTlv::parse(&bad_magic).err(), Some("tlv bad magic"));

    let mut bad_version = fixture.clone();
    bad_version[8] = 0x02;
    assert_eq!(OnieTlv::parse(&bad_version).err(), Some("tlv bad version"));

    let mut bad_len = fixture.clone();
    bad_len[9] = 0;
    bad_len[10] = 2;
    assert_eq!(OnieTlv::parse(&bad_len).err(), Some("tlv bad length"));

    let mut missing_crc = fixture.clone();
    let end = 8 + usize::from(u16::from_be_bytes([fixture[9], fixture[10]]));
    missing_crc[end] = 0x00;
    assert_eq!(OnieTlv::parse(&missing_crc).err(), Some("tlv missing crc"));
}

#[test]
fn onie_tlv_malformed_tlvs_rejected() {
    let num = 2u16.to_be_bytes();
    let overrun = finalize_tlvs(&[ONIE_TLV_TYPE_MAC_BASE, 6, 0x00, 0x11, 0x22, 0x33]);
    assert_eq!(OnieTlv::parse(&overrun).err(), Some("tlv overrun"));

    let short_hdr = finalize_tlvs(&[
        ONIE_TLV_TYPE_MAC_BASE,
        6,
        0x00,
        0x11,
        0x22,
        0x33,
        0x44,
        0x55,
        ONIE_TLV_TYPE_NUM_MACS,
    ]);
    assert_eq!(OnieTlv::parse(&short_hdr).err(), Some("tlv truncated"));

    let missing_mac = build_tlv_bytes(&[(ONIE_TLV_TYPE_NUM_MACS, &num)]);
    assert_eq!(OnieTlv::parse(&missing_mac).err(), Some("tlv missing mac"));

    let missing_num = build_tlv_bytes(&[(ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC)]);
    assert_eq!(OnieTlv::parse(&missing_num).err(), Some("tlv missing num_macs"));

    let dup_mac = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
    ]);
    assert_eq!(OnieTlv::parse(&dup_mac).err(), Some("tlv duplicate mac"));

    let dup_num = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
    ]);
    assert_eq!(OnieTlv::parse(&dup_num).err(), Some("tlv duplicate num_macs"));

    let dup_prod = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
        (ONIE_TLV_TYPE_PRODUCT_NAME, b"a"),
        (ONIE_TLV_TYPE_PRODUCT_NAME, b"b"),
    ]);
    assert_eq!(OnieTlv::parse(&dup_prod).err(), Some("tlv duplicate product"));

    let bad_mac_len = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &[0x01, 0x02, 0x03]),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
    ]);
    assert_eq!(OnieTlv::parse(&bad_mac_len).err(), Some("tlv bad mac len"));

    let bad_num_len = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &[1]),
    ]);
    assert_eq!(OnieTlv::parse(&bad_num_len).err(), Some("tlv bad num_macs len"));

    let zero_num = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &[0, 0]),
    ]);
    assert_eq!(OnieTlv::parse(&zero_num).err(), Some("tlv num_macs zero"));

    let dup_crc = build_tlv_bytes(&[
        (ONIE_TLV_TYPE_MAC_BASE, &TEST_MAC),
        (ONIE_TLV_TYPE_NUM_MACS, &num),
        (ONIE_TLV_TYPE_CRC32, &[0, 0, 0, 0]),
    ]);
    assert_eq!(OnieTlv::parse(&dup_crc).err(), Some("tlv duplicate crc"));
}

#[test]
fn onie_tlv_mac_derivation_carry_and_bounds() {
    let fixture = valid_fixture();
    let mut tlv = OnieTlv::parse(&fixture).unwrap();
    assert_eq!(tlv.derive_mac(0), Ok(TEST_MAC));
    assert_eq!(tlv.derive_mac(1), Ok([0x00, 0x11, 0x22, 0x34, 0x00, 0x00]));
    assert_eq!(tlv.derive_mac(2), Err("mac index out of range"));

    tlv.base_mac = [0x00, 0x11, 0x22, 0x33, 0xFF, 0xFE];
    tlv.num_macs = 4;
    assert_eq!(tlv.derive_mac(1), Ok([0x00, 0x11, 0x22, 0x33, 0xFF, 0xFF]));
    assert_eq!(tlv.derive_mac(2), Ok([0x00, 0x11, 0x22, 0x34, 0x00, 0x00]));
    assert_eq!(tlv.derive_mac(3), Ok([0x00, 0x11, 0x22, 0x34, 0x00, 0x01]));

    tlv.base_mac = [0x00, 0x11, 0x22, 0xFF, 0xFF, 0xFF];
    tlv.num_macs = 2;
    assert_eq!(tlv.derive_mac(1), Ok([0x00, 0x11, 0x22, 0x00, 0x00, 0x00]));
}

#[test]
fn pmic_read_write_and_update_bits() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    i2c.init(50_000_000, 400_000).unwrap();
    let pmic = K1Pmic::new(i2c);
    assert_eq!(PMIC_I2C_ADDR, 0x41);
    let reg = PmicReg::new(0x20);
    let _ = pmic.i2c();

    io.clear_log();
    io.clear_tx();
    pmic.write_reg(reg, 0x5A).unwrap();
    assert_eq!(io.tx_bytes(), vec![0x82, 0x20, 0x5A]);

    io.clear_tx();
    io.queue_rx(&[0x3C]);
    assert_eq!(pmic.read_reg(reg), Ok(0x3C));
    assert_eq!(io.tx_bytes(), vec![0x82, 0x20]);

    io.clear_tx();
    io.queue_rx(&[0xA5]);
    pmic.update_bits(reg, 0x0F, 0x03).unwrap();
    assert_eq!(io.tx_bytes(), vec![0x82, 0x20, 0x82, 0x20, 0xA3]);

    io.clear_tx();
    io.queue_rx(&[0xF0]);
    pmic.update_bits(reg, 0xF0, 0x50).unwrap();
    assert_eq!(io.tx_bytes(), vec![0x82, 0x20, 0x82, 0x20, 0x50]);
}

#[test]
fn pmic_power_ctrl_helpers() {
    let io = MockK1Mmio::new();
    let i2c = K1I2c::new(&io);
    let pmic = K1Pmic::new(i2c);
    let reg = PmicReg::new(0x30);

    io.clear_tx();
    io.queue_rx(&[0x00]);
    pmic.power_ctrl(reg, 0x80, true).unwrap();
    assert_eq!(io.tx_bytes(), vec![0x82, 0x30, 0x82, 0x30, 0x80]);

    io.clear_tx();
    io.queue_rx(&[0x80]);
    pmic.power_ctrl(reg, 0x80, false).unwrap();
    assert_eq!(io.tx_bytes(), vec![0x82, 0x30, 0x82, 0x30, 0x00]);

    io.clear_tx();
    io.queue_rx(&[0x01]);
    pmic.set_power(reg, 0x20, true).unwrap();
    assert_eq!(io.tx_bytes(), vec![0x82, 0x30, 0x82, 0x30, 0x21]);
}
