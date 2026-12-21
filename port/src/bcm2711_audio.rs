//! BCM2711 PWM 3.5 mm stereo audio and VCHIQ Audio Service (AUDS) codec.

use alloc::vec::Vec;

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

// ---------------------------------------------------------------------------
// BCM2711 PWM audio
// ---------------------------------------------------------------------------

pub const BCM2711_PWM_BASE: usize = 0xFE20_C000;

pub const PWM_CTL: usize = 0x00;
pub const PWM_STA: usize = 0x04;
pub const PWM_DMAC: usize = 0x08;
pub const PWM_RNG1: usize = 0x10;
pub const PWM_DAT1: usize = 0x14;
pub const PWM_FIF1: usize = 0x18;
pub const PWM_RNG2: usize = 0x20;

pub const PWM_CTL_PWEN1: u32 = 1 << 0;
pub const PWM_CTL_MODE1: u32 = 1 << 1;
pub const PWM_CTL_RPTL1: u32 = 1 << 2;
pub const PWM_CTL_SBIT1: u32 = 1 << 3;
pub const PWM_CTL_USEF1: u32 = 1 << 4;
pub const PWM_CTL_CLRF1: u32 = 1 << 5;
pub const PWM_CTL_MSEN1: u32 = 1 << 7;
pub const PWM_CTL_PWEN2: u32 = 1 << 8;
pub const PWM_CTL_MODE2: u32 = 1 << 9;
pub const PWM_CTL_RPTL2: u32 = 1 << 10;
pub const PWM_CTL_SBIT2: u32 = 1 << 11;
pub const PWM_CTL_USEF2: u32 = 1 << 12;
pub const PWM_CTL_CLRF2: u32 = 1 << 13;
pub const PWM_CTL_MSEN2: u32 = 1 << 15;

pub const PWM_CTL_AUDIO_STEREO: u32 =
    PWM_CTL_PWEN1 | PWM_CTL_USEF1 | PWM_CTL_PWEN2 | PWM_CTL_USEF2 | PWM_CTL_CLRF1;

pub const PWM_STA_FULL1: u32 = 1 << 0;
pub const PWM_STA_EMPT1: u32 = 1 << 1;
pub const PWM_STA_ERR1: u32 = 1 << 2;
pub const PWM_STA_FULL2: u32 = 1 << 8;
pub const PWM_STA_EMPT2: u32 = 1 << 9;
pub const PWM_STA_ERR2: u32 = 1 << 10;

pub const PWM_DMAC_DREQ_SHIFT: u32 = 0;
pub const PWM_DMAC_DREQ_MASK: u32 = 0xFF;
pub const PWM_DMAC_PANIC_SHIFT: u32 = 8;
pub const PWM_DMAC_PANIC_MASK: u32 = 0xFF << 8;
pub const PWM_DMAC_ENAB: u32 = 1 << 31;
pub const PWM_DMAC_DEFAULT_DREQ: u8 = 8;
pub const PWM_DMAC_DEFAULT_PANIC: u8 = 8;

pub const PWM_RANGE_MIN: u16 = 2;
pub const PWM_AUDIO_CLOCK_HZ: u32 = 100_000_000;
pub const PWM_AUDIO_CHANNELS: u16 = 2;
pub const PWM_MAX_FIFO_POLLS: usize = 10_000;

pub const fn dmac_config(dreq: u8, panic: u8) -> u32 {
    PWM_DMAC_ENAB
        | ((panic as u32) << PWM_DMAC_PANIC_SHIFT)
        | ((dreq as u32) << PWM_DMAC_DREQ_SHIFT)
}

pub fn pwm_range_from_clock(pwm_clk_hz: u32, sample_rate_hz: u32, channels: u16) -> Result<u16> {
    if channels == 0 {
        return Err("bcm2711 pwm: channels must be non-zero");
    }
    if sample_rate_hz == 0 {
        return Err("bcm2711 pwm: sample rate must be non-zero");
    }
    let denom = sample_rate_hz
        .checked_mul(u32::from(channels))
        .ok_or("bcm2711 pwm: sample rate overflow")?;
    let range = pwm_clk_hz / denom;
    if range < u32::from(PWM_RANGE_MIN) || range > u32::from(u16::MAX) {
        return Err("bcm2711 pwm: range out of bounds");
    }
    Ok(range as u16)
}

pub fn pcm_i16_to_pwm(sample: i16, range: u16) -> u16 {
    if range == 0 {
        return 0;
    }
    if sample == i16::MAX {
        return range;
    }
    let shifted = i64::from(sample) + 32768;
    let scaled = (shifted * i64::from(range) + 32767) / 65536;
    scaled.min(i64::from(range)) as u16
}

pub const fn pack_stereo(left: u16, right: u16) -> u32 {
    (left as u32) | ((right as u32) << 16)
}

pub fn pcm_stereo_word(left: i16, right: i16, range: u16) -> u32 {
    pack_stereo(pcm_i16_to_pwm(left, range), pcm_i16_to_pwm(right, range))
}

pub struct PwmAudio<M: Mmio32> {
    mmio: M,
}

impl<M: Mmio32> PwmAudio<M> {
    pub const fn new(mmio: M) -> Self {
        Self { mmio }
    }

    pub fn configure_audio(&self, sample_rate_hz: u32) -> Result<u16> {
        self.configure_audio_with_clock(sample_rate_hz, PWM_AUDIO_CLOCK_HZ, PWM_AUDIO_CHANNELS)
    }

    pub fn configure_audio_with_clock(
        &self,
        sample_rate_hz: u32,
        pwm_clk_hz: u32,
        channels: u16,
    ) -> Result<u16> {
        let range = pwm_range_from_clock(pwm_clk_hz, sample_rate_hz, channels)?;
        self.configure_range(range, PWM_DMAC_DEFAULT_DREQ, PWM_DMAC_DEFAULT_PANIC)?;
        Ok(range)
    }

    pub fn configure_range(&self, range: u16, dreq: u8, panic: u8) -> Result<()> {
        if range < PWM_RANGE_MIN {
            return Err("bcm2711 pwm: range out of bounds");
        }
        self.mmio.write32(PWM_CTL, 0);
        self.mmio.write32(PWM_RNG1, u32::from(range));
        self.mmio.write32(PWM_RNG2, u32::from(range));
        self.mmio.write32(PWM_CTL, PWM_CTL_AUDIO_STEREO);
        self.mmio.write32(PWM_DMAC, dmac_config(dreq, panic));
        Ok(())
    }

    pub fn enable_dma(&self) {
        self.mmio.write32(PWM_DMAC, dmac_config(PWM_DMAC_DEFAULT_DREQ, PWM_DMAC_DEFAULT_PANIC));
    }

    pub fn enable_dma_with(&self, dreq: u8, panic: u8) {
        self.mmio.write32(PWM_DMAC, dmac_config(dreq, panic));
    }

    pub fn disable_dma(&self) {
        self.mmio.write32(PWM_DMAC, 0);
    }

    pub fn disable(&self) {
        self.disable_dma();
        self.mmio.write32(PWM_CTL, 0);
    }

    pub fn fifo_full(&self) -> bool {
        self.mmio.read32(PWM_STA) & PWM_STA_FULL1 != 0
    }

    pub fn fifo_empty(&self) -> bool {
        self.mmio.read32(PWM_STA) & PWM_STA_EMPT1 != 0
    }

    pub fn push_raw(&self, word: u32) -> Result<()> {
        for _ in 0..PWM_MAX_FIFO_POLLS {
            if self.mmio.read32(PWM_STA) & PWM_STA_FULL1 == 0 {
                self.mmio.write32(PWM_FIF1, word);
                return Ok(());
            }
        }
        Err("bcm2711 pwm: fifo full timeout")
    }

    pub fn push_fifo(&self, left: i16, right: i16, range: u16) -> Result<()> {
        self.push_raw(pcm_stereo_word(left, right, range))
    }

    pub fn write_stereo(&self, samples: &[(i16, i16)], range: u16) -> Result<()> {
        for &(left, right) in samples {
            self.push_fifo(left, right, range)?;
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// VCHIQ Audio Service (AUDS) messages
// ---------------------------------------------------------------------------

pub const AUDS_FOURCC: [u8; 4] = *b"AUDS";
pub const AUDS_FOURCC_U32: u32 = u32::from_le_bytes(AUDS_FOURCC);

pub const AUDS_HEADER_WORDS: usize = 4;
pub const AUDS_HEADER_BYTES: usize = AUDS_HEADER_WORDS * 4;
pub const AUDS_OFF_FOURCC: usize = 0;
pub const AUDS_OFF_OPCODE: usize = 4;
pub const AUDS_OFF_LENGTH: usize = 8;
pub const AUDS_OFF_MSG_ID: usize = 12;

pub const AUDS_OP_OPEN: u32 = 1;
pub const AUDS_OP_START: u32 = 2;
pub const AUDS_OP_STOP: u32 = 3;
pub const AUDS_OP_CONFIG: u32 = 4;
pub const AUDS_OP_WRITE: u32 = 5;
pub const AUDS_OP_COMPLETE: u32 = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioMessage {
    Open { sample_rate: u32, channels: u16, bits_per_sample: u16 },
    Start,
    Stop,
    Config { channels: u16, sample_rate: u32, bits_per_sample: u16 },
    Write { data: Vec<u8> },
    Complete { status: u32, length: u32 },
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn read_u32(bytes: &[u8], off: usize) -> Result<u32> {
    let end = off.checked_add(4).ok_or("bcm2711 audio: offset overflow")?;
    let slice = bytes.get(off..end).ok_or("bcm2711 audio: truncated auds field")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

impl AudioMessage {
    pub const fn opcode(&self) -> u32 {
        match self {
            AudioMessage::Open { .. } => AUDS_OP_OPEN,
            AudioMessage::Start => AUDS_OP_START,
            AudioMessage::Stop => AUDS_OP_STOP,
            AudioMessage::Config { .. } => AUDS_OP_CONFIG,
            AudioMessage::Write { .. } => AUDS_OP_WRITE,
            AudioMessage::Complete { .. } => AUDS_OP_COMPLETE,
        }
    }

    pub fn payload_len(&self) -> usize {
        match self {
            AudioMessage::Open { .. } | AudioMessage::Config { .. } => 12,
            AudioMessage::Start | AudioMessage::Stop => 0,
            AudioMessage::Write { data } => data.len(),
            AudioMessage::Complete { .. } => 8,
        }
    }

    /// Frame as `[AUDS, opcode, payload_len, msg_id, payload...]`, all LE u32.
    pub fn encode(&self, msg_id: u32) -> Vec<u8> {
        let payload_len = self.payload_len();
        let mut out = Vec::with_capacity(AUDS_HEADER_BYTES + payload_len);
        push_u32(&mut out, AUDS_FOURCC_U32);
        push_u32(&mut out, self.opcode());
        push_u32(&mut out, payload_len as u32);
        push_u32(&mut out, msg_id);
        match self {
            AudioMessage::Open { sample_rate, channels, bits_per_sample } => {
                push_u32(&mut out, *sample_rate);
                push_u32(&mut out, u32::from(*channels));
                push_u32(&mut out, u32::from(*bits_per_sample));
            }
            AudioMessage::Start | AudioMessage::Stop => {}
            AudioMessage::Config { channels, sample_rate, bits_per_sample } => {
                push_u32(&mut out, u32::from(*channels));
                push_u32(&mut out, *sample_rate);
                push_u32(&mut out, u32::from(*bits_per_sample));
            }
            AudioMessage::Write { data } => out.extend_from_slice(data),
            AudioMessage::Complete { status, length } => {
                push_u32(&mut out, *status);
                push_u32(&mut out, *length);
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<(u32, AudioMessage)> {
        if bytes.len() < AUDS_HEADER_BYTES {
            return Err("bcm2711 audio: truncated vchiq header");
        }
        if read_u32(bytes, AUDS_OFF_FOURCC)? != AUDS_FOURCC_U32 {
            return Err("bcm2711 audio: bad auds fourcc");
        }
        let opcode = read_u32(bytes, AUDS_OFF_OPCODE)?;
        let payload_len = read_u32(bytes, AUDS_OFF_LENGTH)?;
        let msg_id = read_u32(bytes, AUDS_OFF_MSG_ID)?;
        let declared =
            usize::try_from(payload_len).map_err(|_| "bcm2711 audio: payload length overflow")?;
        let payload = &bytes[AUDS_HEADER_BYTES..];
        if payload.len() < declared {
            return Err("bcm2711 audio: truncated auds payload");
        }
        if payload.len() > declared {
            return Err("bcm2711 audio: trailing bytes after auds message");
        }
        let message = match opcode {
            AUDS_OP_OPEN => {
                if declared != 12 {
                    return Err("bcm2711 audio: bad open payload length");
                }
                let sample_rate = read_u32(payload, 0)?;
                let channels = u16::try_from(read_u32(payload, 4)?)
                    .map_err(|_| "bcm2711 audio: channels out of range")?;
                let bits_per_sample = u16::try_from(read_u32(payload, 8)?)
                    .map_err(|_| "bcm2711 audio: bits per sample out of range")?;
                AudioMessage::Open { sample_rate, channels, bits_per_sample }
            }
            AUDS_OP_START => {
                if declared != 0 {
                    return Err("bcm2711 audio: bad start payload length");
                }
                AudioMessage::Start
            }
            AUDS_OP_STOP => {
                if declared != 0 {
                    return Err("bcm2711 audio: bad stop payload length");
                }
                AudioMessage::Stop
            }
            AUDS_OP_CONFIG => {
                if declared != 12 {
                    return Err("bcm2711 audio: bad config payload length");
                }
                let channels = u16::try_from(read_u32(payload, 0)?)
                    .map_err(|_| "bcm2711 audio: channels out of range")?;
                let sample_rate = read_u32(payload, 4)?;
                let bits_per_sample = u16::try_from(read_u32(payload, 8)?)
                    .map_err(|_| "bcm2711 audio: bits per sample out of range")?;
                AudioMessage::Config { channels, sample_rate, bits_per_sample }
            }
            AUDS_OP_WRITE => AudioMessage::Write { data: payload.to_vec() },
            AUDS_OP_COMPLETE => {
                if declared != 8 {
                    return Err("bcm2711 audio: bad complete payload length");
                }
                let status = read_u32(payload, 0)?;
                let length = read_u32(payload, 4)?;
                AudioMessage::Complete { status, length }
            }
            _ => return Err("bcm2711 audio: unknown auds opcode"),
        };
        Ok((msg_id, message))
    }
}

pub fn encode_audio_message(message: &AudioMessage, msg_id: u32) -> Vec<u8> {
    message.encode(msg_id)
}

pub fn decode_audio_message(bytes: &[u8]) -> Result<(u32, AudioMessage)> {
    AudioMessage::decode(bytes)
}
