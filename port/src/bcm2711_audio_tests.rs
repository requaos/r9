//! Mock Mmio32 tests for BCM2711 PWM audio and the VCHIQ AUDS codec.

use core::cell::{Cell, RefCell};
use std::collections::VecDeque;

use crate::bcm2711_audio::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockMmio {
    regs: RefCell<[u32; 64]>,
    log: RefCell<Vec<Op>>,
    fifo: RefCell<Vec<u32>>,
    sta_script: RefCell<VecDeque<u32>>,
    default_sta: Cell<u32>,
}

impl MockMmio {
    fn new() -> Self {
        Self {
            regs: RefCell::new([0; 64]),
            log: RefCell::new(Vec::new()),
            fifo: RefCell::new(Vec::new()),
            sta_script: RefCell::new(VecDeque::new()),
            default_sta: Cell::new(PWM_STA_EMPT1),
        }
    }

    fn reg(&self, off: usize) -> u32 {
        self.regs.borrow()[off / 4]
    }

    fn set_default_sta(&self, val: u32) {
        self.default_sta.set(val);
    }

    fn set_script(&self, values: &[u32]) {
        self.sta_script.borrow_mut().clear();
        self.sta_script.borrow_mut().extend(values.iter().copied());
    }

    fn fifo_words(&self) -> Vec<u32> {
        self.fifo.borrow().clone()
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
        if off == PWM_STA {
            if let Some(val) = self.sta_script.borrow_mut().pop_front() {
                return val;
            }
            return self.default_sta.get();
        }
        self.regs.borrow()[off / 4]
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        self.regs.borrow_mut()[off / 4] = val;
        if off == PWM_FIF1 {
            self.fifo.borrow_mut().push(val);
        }
    }
}

// ---------------------------------------------------------------------------
// PWM audio
// ---------------------------------------------------------------------------

#[test]
fn pwm_register_map_and_bit_layout() {
    assert_eq!(BCM2711_PWM_BASE, 0xFE20_C000);
    assert_eq!(PWM_CTL, 0x00);
    assert_eq!(PWM_STA, 0x04);
    assert_eq!(PWM_DMAC, 0x08);
    assert_eq!(PWM_RNG1, 0x10);
    assert_eq!(PWM_DAT1, 0x14);
    assert_eq!(PWM_FIF1, 0x18);
    assert_eq!(PWM_RNG2, 0x20);

    assert_eq!(PWM_CTL_PWEN1, 1 << 0);
    assert_eq!(PWM_CTL_MODE1, 1 << 1);
    assert_eq!(PWM_CTL_RPTL1, 1 << 2);
    assert_eq!(PWM_CTL_SBIT1, 1 << 3);
    assert_eq!(PWM_CTL_USEF1, 1 << 4);
    assert_eq!(PWM_CTL_CLRF1, 1 << 5);
    assert_eq!(PWM_CTL_MSEN1, 1 << 7);
    assert_eq!(PWM_CTL_PWEN2, 1 << 8);
    assert_eq!(PWM_CTL_MODE2, 1 << 9);
    assert_eq!(PWM_CTL_RPTL2, 1 << 10);
    assert_eq!(PWM_CTL_SBIT2, 1 << 11);
    assert_eq!(PWM_CTL_USEF2, 1 << 12);
    assert_eq!(PWM_CTL_CLRF2, 1 << 13);
    assert_eq!(PWM_CTL_MSEN2, 1 << 15);

    assert_eq!(PWM_CTL_AUDIO_STEREO, 0x1131);
    assert_eq!(
        PWM_CTL_AUDIO_STEREO,
        PWM_CTL_PWEN1 | PWM_CTL_USEF1 | PWM_CTL_PWEN2 | PWM_CTL_USEF2 | PWM_CTL_CLRF1
    );
    assert_eq!(
        PWM_CTL_AUDIO_STEREO
            & (PWM_CTL_MODE1
                | PWM_CTL_RPTL1
                | PWM_CTL_SBIT1
                | PWM_CTL_MSEN1
                | PWM_CTL_CLRF2
                | PWM_CTL_MSEN2),
        0
    );

    assert_eq!(PWM_STA_FULL1, 1 << 0);
    assert_eq!(PWM_STA_EMPT1, 1 << 1);
    assert_eq!(PWM_STA_ERR1, 1 << 2);
    assert_eq!(PWM_STA_FULL2, 1 << 8);
    assert_eq!(PWM_STA_EMPT2, 1 << 9);
    assert_eq!(PWM_STA_ERR2, 1 << 10);

    assert_eq!(PWM_DMAC_DREQ_SHIFT, 0);
    assert_eq!(PWM_DMAC_DREQ_MASK, 0xFF);
    assert_eq!(PWM_DMAC_PANIC_SHIFT, 8);
    assert_eq!(PWM_DMAC_PANIC_MASK, 0xFF00);
    assert_eq!(PWM_DMAC_ENAB, 1 << 31);
    assert_eq!(PWM_DMAC_DEFAULT_DREQ, 8);
    assert_eq!(PWM_DMAC_DEFAULT_PANIC, 8);
    assert_eq!(dmac_config(0, 0), PWM_DMAC_ENAB);
    assert_eq!(dmac_config(0x10, 0x20), 0x8000_2010);
    assert_eq!(dmac_config(0xFF, 0xFF), 0x8000_FFFF);
    assert_eq!((dmac_config(0xAB, 0xCD) & PWM_DMAC_DREQ_MASK), 0xAB);
    assert_eq!((dmac_config(0xAB, 0xCD) & PWM_DMAC_PANIC_MASK), 0xCD00);
}

#[test]
fn pwm_setup_sequence_and_registers() {
    let mock = MockMmio::new();
    let pwm = PwmAudio::new(&mock);

    let range = pwm.configure_audio(48_000).unwrap();
    assert_eq!(range, 1041);
    assert_eq!(mock.reg(PWM_RNG1), 1041);
    assert_eq!(mock.reg(PWM_RNG2), 1041);
    assert_eq!(mock.reg(PWM_CTL), PWM_CTL_AUDIO_STEREO);
    assert_eq!(mock.reg(PWM_DMAC), dmac_config(8, 8));
    assert_eq!(mock.reg(PWM_DMAC), 0x8000_0808);
    assert_eq!(
        mock.reg(PWM_CTL)
            & (PWM_CTL_PWEN1 | PWM_CTL_PWEN2 | PWM_CTL_USEF1 | PWM_CTL_USEF2 | PWM_CTL_CLRF1),
        PWM_CTL_PWEN1 | PWM_CTL_PWEN2 | PWM_CTL_USEF1 | PWM_CTL_USEF2 | PWM_CTL_CLRF1
    );
    assert_eq!(
        mock.log(),
        vec![
            Op::Write(PWM_CTL, 0),
            Op::Write(PWM_RNG1, 1041),
            Op::Write(PWM_RNG2, 1041),
            Op::Write(PWM_CTL, PWM_CTL_AUDIO_STEREO),
            Op::Write(PWM_DMAC, 0x8000_0808),
        ]
    );

    mock.clear_log();
    let range = pwm.configure_audio_with_clock(44_100, PWM_AUDIO_CLOCK_HZ, 2).unwrap();
    assert_eq!(range, 1133);
    assert_eq!(mock.reg(PWM_RNG1), 1133);
    assert_eq!(mock.reg(PWM_RNG2), 1133);
    assert_eq!(mock.reg(PWM_DMAC), 0x8000_0808);
    assert_eq!(
        mock.log(),
        vec![
            Op::Write(PWM_CTL, 0),
            Op::Write(PWM_RNG1, 1133),
            Op::Write(PWM_RNG2, 1133),
            Op::Write(PWM_CTL, PWM_CTL_AUDIO_STEREO),
            Op::Write(PWM_DMAC, 0x8000_0808),
        ]
    );

    mock.clear_log();
    let range = pwm.configure_audio_with_clock(48_000, 100_000_000, 1).unwrap();
    assert_eq!(range, 2083);
    assert_eq!(mock.reg(PWM_RNG1), 2083);
    assert_eq!(mock.reg(PWM_RNG2), 2083);
}

#[test]
fn pwm_custom_dma_enable_and_disable() {
    let mock = MockMmio::new();
    let pwm = PwmAudio::new(&mock);

    pwm.configure_range(1024, 0x10, 0x20).unwrap();
    assert_eq!(mock.reg(PWM_RNG1), 1024);
    assert_eq!(mock.reg(PWM_RNG2), 1024);
    assert_eq!(mock.reg(PWM_CTL), PWM_CTL_AUDIO_STEREO);
    assert_eq!(mock.reg(PWM_DMAC), 0x8000_2010);
    assert_eq!(
        mock.log(),
        vec![
            Op::Write(PWM_CTL, 0),
            Op::Write(PWM_RNG1, 1024),
            Op::Write(PWM_RNG2, 1024),
            Op::Write(PWM_CTL, PWM_CTL_AUDIO_STEREO),
            Op::Write(PWM_DMAC, 0x8000_2010),
        ]
    );

    mock.clear_log();
    pwm.enable_dma();
    assert_eq!(mock.log(), vec![Op::Write(PWM_DMAC, dmac_config(8, 8))]);
    assert_eq!(mock.reg(PWM_DMAC), 0x8000_0808);

    mock.clear_log();
    pwm.enable_dma_with(0xFF, 0xFF);
    assert_eq!(mock.log(), vec![Op::Write(PWM_DMAC, 0x8000_FFFF)]);
    assert_eq!(mock.reg(PWM_DMAC), 0x8000_FFFF);

    mock.clear_log();
    pwm.disable_dma();
    assert_eq!(mock.log(), vec![Op::Write(PWM_DMAC, 0)]);
    assert_eq!(mock.reg(PWM_DMAC), 0);

    mock.clear_log();
    pwm.disable();
    assert_eq!(mock.log(), vec![Op::Write(PWM_DMAC, 0), Op::Write(PWM_CTL, 0)]);
    assert_eq!(mock.reg(PWM_CTL), 0);
}

#[test]
fn pwm_range_math_and_validation() {
    assert_eq!(pwm_range_from_clock(100_000_000, 48_000, 2).unwrap(), 1041);
    assert_eq!(pwm_range_from_clock(100_000_000, 44_100, 2).unwrap(), 1133);
    assert_eq!(pwm_range_from_clock(100_000_000, 48_000, 1).unwrap(), 2083);
    assert_eq!(pwm_range_from_clock(100_000_000, 44_100, 1).unwrap(), 2267);
    assert_eq_range(100_000_000, 20_000, 2, 2500);

    assert!(pwm_range_from_clock(100_000_000, 0, 2).is_err());
    assert!(pwm_range_from_clock(100_000_000, 48_000, 0).is_err());
    assert!(pwm_range_from_clock(0, 48_000, 2).is_err());
    assert!(pwm_range_from_clock(1_000, 48_000, 2).is_err());
    assert!(pwm_range_from_clock(u32::MAX, 1, 2).is_err());
    assert!(pwm_range_from_clock(u32::MAX, u32::MAX, 2).is_err());

    let mock = MockMmio::new();
    let pwm = PwmAudio::new(&mock);
    assert!(pwm.configure_audio(0).is_err());
    assert!(pwm.configure_audio(1).is_err());
    assert!(pwm.configure_audio_with_clock(48_000, 100, 2).is_err());
    assert!(pwm.configure_audio_with_clock(48_000, 100_000_000, 0).is_err());
    assert!(pwm.configure_range(0, 8, 8).is_err());
    assert!(pwm.configure_range(1, 8, 8).is_err());
    assert!(mock.log().is_empty());
}

fn assert_eq_range(clk: u32, rate: u32, channels: u16, expected: u16) {
    assert_eq!(pwm_range_from_clock(clk, rate, channels).unwrap(), expected);
}

// ---------------------------------------------------------------------------
// PCM to PWM conversion and stereo packing
// ---------------------------------------------------------------------------

#[test]
fn pcm_i16_to_pwm_min_zero_max_and_midpoints() {
    assert_eq!(pcm_i16_to_pwm(i16::MIN, 1024), 0);
    assert_eq!(pcm_i16_to_pwm(0, 1024), 512);
    assert_eq!(pcm_i16_to_pwm(i16::MAX, 1024), 1024);
    assert_eq!(pcm_i16_to_pwm(i16::MIN + 1, 1024), 0);
    assert_eq!(pcm_i16_to_pwm(-16384, 1024), 256);
    assert_eq!(pcm_i16_to_pwm(16384, 1024), 768);
    assert_eq!(pcm_i16_to_pwm(32766, 1024), 1024);

    assert_eq!(pcm_i16_to_pwm(i16::MIN, 2048), 0);
    assert_eq!(pcm_i16_to_pwm(0, 2048), 1024);
    assert_eq!(pcm_i16_to_pwm(i16::MAX, 2048), 2048);
    assert_eq!(pcm_i16_to_pwm(-8192, 2048), 768);
    assert_eq!(pcm_i16_to_pwm(8192, 2048), 1280);

    // Range 65535 must not overflow i32 or exceed the range.
    assert_eq!(pcm_i16_to_pwm(i16::MIN, u16::MAX), 0);
    assert_eq!(pcm_i16_to_pwm(0, u16::MAX), 32767);
    assert_eq!(pcm_i16_to_pwm(i16::MAX, u16::MAX), u16::MAX);

    // Zero range maps everything to zero; range 1 clamps to the endpoints.
    assert_eq!(pcm_i16_to_pwm(i16::MIN, 0), 0);
    assert_eq!(pcm_i16_to_pwm(0, 0), 0);
    assert_eq!(pcm_i16_to_pwm(i16::MAX, 0), 0);
    assert_eq!(pcm_i16_to_pwm(i16::MIN, 1), 0);
    assert_eq!(pcm_i16_to_pwm(0, 1), 0);
    assert_eq!(pcm_i16_to_pwm(i16::MAX, 1), 1);

    let samples = [
        i16::MIN,
        i16::MIN + 1,
        -20_000,
        -16_384,
        -1,
        0,
        1,
        16_384,
        20_000,
        i16::MAX - 1,
        i16::MAX,
    ];
    let mut prev = 0u16;
    for sample in samples {
        let duty = pcm_i16_to_pwm(sample, 1000);
        assert!(duty <= 1000, "duty {duty} out of range for {sample}");
        assert!(duty >= prev, "non-monotonic at {sample}: {duty} < {prev}");
        prev = duty;
    }
    assert_eq!(prev, 1000);
    assert_eq!(pcm_i16_to_pwm(0, 1000), 500);
}

#[test]
fn pwm_stereo_packing() {
    assert_eq!(pack_stereo(0x1234, 0xABCD), 0xABCD_1234);
    assert_eq!(pack_stereo(0x0400, 0x0000), 0x0000_0400);
    assert_eq!(pack_stereo(0, 0xFFFF), 0xFFFF_0000);
    assert_eq!(pcm_stereo_word(i16::MIN, i16::MAX, 1024), 0x0400_0000);
    assert_eq!(pcm_stereo_word(0, 0, 1024), 0x0200_0200);
    assert_eq!(pcm_stereo_word(i16::MAX, i16::MIN, 2048), 0x0000_0800);
}

// ---------------------------------------------------------------------------
// FIFO polling and writes
// ---------------------------------------------------------------------------

#[test]
fn pwm_fifo_push_polling_and_status() {
    let mock = MockMmio::new();
    let pwm = PwmAudio::new(&mock);

    assert!(pwm.fifo_empty());
    assert!(!pwm.fifo_full());
    assert_eq!(mock.log(), vec![Op::Read(PWM_STA), Op::Read(PWM_STA)]);

    mock.clear_log();
    pwm.push_fifo(i16::MIN, i16::MAX, 1024).unwrap();
    assert_eq!(mock.log(), vec![Op::Read(PWM_STA), Op::Write(PWM_FIF1, 0x0400_0000)]);
    assert_eq!(mock.fifo_words(), vec![0x0400_0000]);

    // FULL1 forces polling; FULL wins even when EMPT1 is also set.
    mock.clear_log();
    mock.set_script(&[PWM_STA_FULL1, PWM_STA_FULL1 | PWM_STA_EMPT1, 0]);
    pwm.push_raw(0xDEAD_BEEF).unwrap();
    assert_eq!(
        mock.log(),
        vec![
            Op::Read(PWM_STA),
            Op::Read(PWM_STA),
            Op::Read(PWM_STA),
            Op::Write(PWM_FIF1, 0xDEAD_BEEF),
        ]
    );
    assert_eq!(mock.fifo_words(), vec![0x0400_0000, 0xDEAD_BEEF]);

    mock.set_default_sta(PWM_STA_FULL1);
    assert!(pwm.fifo_full());
    assert!(!pwm.fifo_empty());

    mock.set_default_sta(PWM_STA_FULL1 | PWM_STA_EMPT1);
    assert!(pwm.fifo_full());
    assert!(pwm.fifo_empty());
}

#[test]
fn pwm_fifo_push_timeout() {
    let mock = MockMmio::new();
    mock.set_default_sta(PWM_STA_FULL1);
    let pwm = PwmAudio::new(&mock);

    assert!(pwm.push_raw(0x1234_5678).is_err());
    let log = mock.log();
    assert_eq!(log.len(), PWM_MAX_FIFO_POLLS);
    assert!(log.iter().all(|op| *op == Op::Read(PWM_STA)));
    assert!(mock.fifo_words().is_empty());

    mock.clear_log();
    assert!(pwm.push_fifo(0, 0, 1024).is_err());
    assert_eq!(mock.log().len(), PWM_MAX_FIFO_POLLS);
    assert!(mock.fifo_words().is_empty());
}

#[test]
fn pwm_write_stereo_frames() {
    let mock = MockMmio::new();
    let pwm = PwmAudio::new(&mock);

    pwm.write_stereo(&[(i16::MIN, i16::MAX), (0, 0), (i16::MAX, i16::MIN)], 1024).unwrap();
    assert_eq!(mock.fifo_words(), vec![0x0400_0000, 0x0200_0200, 0x0000_0400]);
    assert_eq!(mock.log().len(), 6);

    mock.clear_log();
    pwm.write_stereo(&[], 1024).unwrap();
    assert!(mock.log().is_empty());
}

// ---------------------------------------------------------------------------
// VCHIQ AUDS message codec
// ---------------------------------------------------------------------------

fn read_le_u32(bytes: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([bytes[off], bytes[off + 1], bytes[off + 2], bytes[off + 3]])
}

fn words(values: &[u32]) -> Vec<u8> {
    let mut out = Vec::new();
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out
}

fn frame(opcode: u32, payload: &[u8], msg_id: u32) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&AUDS_FOURCC);
    out.extend_from_slice(&opcode.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&msg_id.to_le_bytes());
    out.extend_from_slice(payload);
    out
}

#[test]
fn auds_constants() {
    assert_eq!(AUDS_FOURCC, *b"AUDS");
    assert_eq!(AUDS_FOURCC_U32, u32::from_le_bytes(*b"AUDS"));
    assert_eq!(AUDS_HEADER_WORDS, 4);
    assert_eq!(AUDS_HEADER_BYTES, 16);
    assert_eq!(AUDS_OFF_FOURCC, 0);
    assert_eq!(AUDS_OFF_OPCODE, 4);
    assert_eq!(AUDS_OFF_LENGTH, 8);
    assert_eq!(AUDS_OFF_MSG_ID, 12);
    assert_eq!(AUDS_OP_OPEN, 1);
    assert_eq!(AUDS_OP_START, 2);
    assert_eq!(AUDS_OP_STOP, 3);
    assert_eq!(AUDS_OP_CONFIG, 4);
    assert_eq!(AUDS_OP_WRITE, 5);
    assert_eq!(AUDS_OP_COMPLETE, 6);

    assert_eq!(
        AudioMessage::Open { sample_rate: 0, channels: 0, bits_per_sample: 0 }.opcode(),
        AUDS_OP_OPEN
    );
    assert_eq!(AudioMessage::Start.opcode(), AUDS_OP_START);
    assert_eq!(AudioMessage::Stop.opcode(), AUDS_OP_STOP);
    assert_eq!(
        AudioMessage::Config { channels: 0, sample_rate: 0, bits_per_sample: 0 }.opcode(),
        AUDS_OP_CONFIG
    );
    assert_eq!(AudioMessage::Write { data: Vec::new() }.opcode(), AUDS_OP_WRITE);
    assert_eq!(AudioMessage::Complete { status: 0, length: 0 }.opcode(), AUDS_OP_COMPLETE);
}

#[test]
fn auds_message_framing_round_trip() {
    let messages = [
        AudioMessage::Open { sample_rate: 48_000, channels: 2, bits_per_sample: 16 },
        AudioMessage::Start,
        AudioMessage::Stop,
        AudioMessage::Config { channels: 2, sample_rate: 44_100, bits_per_sample: 16 },
        AudioMessage::Write { data: vec![0x00, 0x01, 0x02, 0x03, 0xFE, 0xFF] },
        AudioMessage::Complete { status: 0, length: 4096 },
    ];

    for (idx, msg) in messages.iter().enumerate() {
        let msg_id = 0x1000 + idx as u32;
        let bytes = msg.encode(msg_id);
        assert_eq!(bytes.len(), AUDS_HEADER_BYTES + msg.payload_len());
        assert_eq!(&bytes[0..4], &AUDS_FOURCC);
        assert_eq!(read_le_u32(&bytes, AUDS_OFF_OPCODE), msg.opcode());
        assert_eq!(read_le_u32(&bytes, AUDS_OFF_LENGTH) as usize, bytes.len() - AUDS_HEADER_BYTES);
        assert_eq!(read_le_u32(&bytes, AUDS_OFF_MSG_ID), msg_id);
        assert_eq!(encode_audio_message(msg, msg_id), bytes);

        let (decoded_id, decoded) = AudioMessage::decode(&bytes).unwrap();
        assert_eq!(decoded_id, msg_id);
        assert_eq!(&decoded, msg);
        assert_eq!(decode_audio_message(&bytes).unwrap(), (msg_id, msg.clone()));
    }

    for msg_id in [0u32, 1, 0xABCD_EF01, u32::MAX] {
        let bytes = AudioMessage::Start.encode(msg_id);
        assert_eq!(read_le_u32(&bytes, AUDS_OFF_MSG_ID), msg_id);
        assert_eq!(AudioMessage::decode(&bytes).unwrap(), (msg_id, AudioMessage::Start));
    }
}

#[test]
fn auds_exact_wire_layout() {
    let bytes =
        AudioMessage::Open { sample_rate: 48_000, channels: 2, bits_per_sample: 16 }.encode(7);
    assert_eq!(bytes.len(), 28);
    assert_eq!(&bytes[..4], b"AUDS");
    assert_eq!(read_le_u32(&bytes, 4), AUDS_OP_OPEN);
    assert_eq!(read_le_u32(&bytes, 8), 12);
    assert_eq!(read_le_u32(&bytes, 12), 7);
    assert_eq!(read_le_u32(&bytes, 16), 48_000);
    assert_eq!(read_le_u32(&bytes, 20), 2);
    assert_eq!(read_le_u32(&bytes, 24), 16);

    let bytes =
        AudioMessage::Config { channels: 2, sample_rate: 44_100, bits_per_sample: 24 }.encode(9);
    assert_eq!(bytes.len(), 28);
    assert_eq!(&bytes[..4], b"AUDS");
    assert_eq!(read_le_u32(&bytes, 4), AUDS_OP_CONFIG);
    assert_eq!(read_le_u32(&bytes, 8), 12);
    assert_eq!(read_le_u32(&bytes, 12), 9);
    assert_eq!(read_le_u32(&bytes, 16), 2);
    assert_eq!(read_le_u32(&bytes, 20), 44_100);
    assert_eq!(read_le_u32(&bytes, 24), 24);

    let bytes = AudioMessage::Start.encode(0xABCD_1234);
    assert_eq!(bytes.len(), 16);
    assert_eq!(&bytes[..4], b"AUDS");
    assert_eq!(read_le_u32(&bytes, 4), AUDS_OP_START);
    assert_eq!(read_le_u32(&bytes, 8), 0);
    assert_eq!(read_le_u32(&bytes, 12), 0xABCD_1234);

    let bytes = AudioMessage::Stop.encode(u32::MAX);
    assert_eq!(bytes.len(), 16);
    assert_eq!(&bytes[..4], b"AUDS");
    assert_eq!(read_le_u32(&bytes, 4), AUDS_OP_STOP);
    assert_eq!(read_le_u32(&bytes, 8), 0);
    assert_eq!(read_le_u32(&bytes, 12), u32::MAX);

    let bytes = AudioMessage::Complete { status: 3, length: 4096 }.encode(42);
    assert_eq!(bytes.len(), 24);
    assert_eq!(&bytes[..4], b"AUDS");
    assert_eq!(read_le_u32(&bytes, 4), AUDS_OP_COMPLETE);
    assert_eq!(read_le_u32(&bytes, 8), 8);
    assert_eq!(read_le_u32(&bytes, 12), 42);
    assert_eq!(read_le_u32(&bytes, 16), 3);
    assert_eq!(read_le_u32(&bytes, 20), 4096);

    let bytes = AudioMessage::Write { data: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x5A] }.encode(5);
    assert_eq!(bytes.len(), 21);
    assert_eq!(&bytes[..4], b"AUDS");
    assert_eq!(read_le_u32(&bytes, 4), AUDS_OP_WRITE);
    assert_eq!(read_le_u32(&bytes, 8), 5);
    assert_eq!(read_le_u32(&bytes, 12), 5);
    assert_eq!(&bytes[16..], &[0xDE, 0xAD, 0xBE, 0xEF, 0x5A]);
    assert_eq!(
        AudioMessage::decode(&bytes).unwrap(),
        (5, AudioMessage::Write { data: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x5A] })
    );

    let bytes = AudioMessage::Write { data: Vec::new() }.encode(6);
    assert_eq!(bytes.len(), 16);
    assert_eq!(read_le_u32(&bytes, 8), 0);
    assert_eq!(
        AudioMessage::decode(&bytes).unwrap(),
        (6, AudioMessage::Write { data: Vec::new() })
    );
}

#[test]
fn auds_rejects_malformed_and_truncated() {
    let start = AudioMessage::Start.encode(1);
    let config =
        AudioMessage::Config { channels: 2, sample_rate: 48_000, bits_per_sample: 16 }.encode(3);

    assert!(AudioMessage::decode(&[]).is_err());
    assert!(AudioMessage::decode(&[0u8; 15]).is_err());
    assert!(AudioMessage::decode(&start[..15]).is_err());

    let mut bad = start.clone();
    bad[0] = b'X';
    assert!(AudioMessage::decode(&bad).is_err());
    let mut bad = start.clone();
    bad[3] ^= 0xFF;
    assert!(AudioMessage::decode(&bad).is_err());

    let mut bad = start.clone();
    bad[4..8].copy_from_slice(&0u32.to_le_bytes());
    assert!(AudioMessage::decode(&bad).is_err());
    let mut bad = start.clone();
    bad[4..8].copy_from_slice(&99u32.to_le_bytes());
    assert!(AudioMessage::decode(&bad).is_err());

    assert!(AudioMessage::decode(&config[..config.len() - 1]).is_err());
    assert!(AudioMessage::decode(&config[..20]).is_err());
    assert!(AudioMessage::decode(&config[..16]).is_err());

    let mut trailing = start.clone();
    trailing.push(0);
    assert!(AudioMessage::decode(&trailing).is_err());
    let mut trailing = config.clone();
    trailing.push(0);
    assert!(AudioMessage::decode(&trailing).is_err());

    let mut short_len = config.clone();
    short_len[8..12].copy_from_slice(&0u32.to_le_bytes());
    assert!(AudioMessage::decode(&short_len).is_err());
    let mut long_len = config.clone();
    long_len[8..12].copy_from_slice(&100u32.to_le_bytes());
    assert!(AudioMessage::decode(&long_len).is_err());

    assert!(AudioMessage::decode(&frame(AUDS_OP_START, &[0; 4], 1)).is_err());
    assert!(AudioMessage::decode(&frame(AUDS_OP_STOP, &[0; 4], 1)).is_err());
    assert!(AudioMessage::decode(&frame(AUDS_OP_OPEN, &[0; 8], 1)).is_err());
    assert!(AudioMessage::decode(&frame(AUDS_OP_OPEN, &[0; 16], 1)).is_err());
    assert!(AudioMessage::decode(&frame(AUDS_OP_CONFIG, &[0; 8], 1)).is_err());
    assert!(AudioMessage::decode(&frame(AUDS_OP_COMPLETE, &[0; 4], 1)).is_err());
    assert!(AudioMessage::decode(&frame(AUDS_OP_COMPLETE, &[0; 12], 1)).is_err());

    let open_bad_channels = frame(AUDS_OP_OPEN, &words(&[48_000, 0x1_0000, 16]), 1);
    assert!(AudioMessage::decode(&open_bad_channels).is_err());
    let open_bad_bps = frame(AUDS_OP_OPEN, &words(&[48_000, 2, 0x1_0000]), 1);
    assert!(AudioMessage::decode(&open_bad_bps).is_err());
    let config_bad_channels = frame(AUDS_OP_CONFIG, &words(&[0x1_0000, 48_000, 16]), 1);
    assert!(AudioMessage::decode(&config_bad_channels).is_err());
    let config_bad_bps = frame(AUDS_OP_CONFIG, &words(&[2, 48_000, 0x1_0000]), 1);
    assert!(AudioMessage::decode(&config_bad_bps).is_err());

    assert!(AudioMessage::decode(&start).is_ok());
    assert!(AudioMessage::decode(&config).is_ok());
}
