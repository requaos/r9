//! The PCM jitter ring: a fixed-capacity circular buffer of interleaved
//! sample frames with silence fill on starvation and frame accounting on
//! overflow (`docs/r9-network-audio.md` §5.2).
//!
//! Samples live on one scale — signed 24-bit, the widest format the device
//! speaks — so 16-bit wire samples are scaled by 256 on entry and shifted
//! back on exit. A frame is `channels` samples; the ring holds frames, not
//! bytes, and never reallocates after [`PcmRing::new`].

use crate::stat::{AudioErr, AudioStatRecord};

/// The widest frame the engine handles: 5.1.
pub const MAX_CHANNELS: usize = 6;

/// The largest signed 24-bit sample.
pub const MAX_SAMPLE: i32 = 8_388_607;

/// The smallest signed 24-bit sample.
pub const MIN_SAMPLE: i32 = -8_388_608;

/// What the device is playing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    /// Frames per second.
    pub sample_rate: u32,
    /// 1, 2 or 6.
    pub channels: u8,
    /// 16 or 24.
    pub bit_depth: u8,
}

impl PcmFormat {
    /// A format, refused when the rate is zero or a width is not one the
    /// device speaks.
    pub fn new(sample_rate: u32, channels: u8, bit_depth: u8) -> Result<PcmFormat, AudioErr> {
        let format = PcmFormat { sample_rate, channels, bit_depth };
        format.validate()?;
        Ok(format)
    }

    /// The format a telemetry record reports.
    pub fn from_stat(stat: &AudioStatRecord) -> Result<PcmFormat, AudioErr> {
        PcmFormat::new(stat.sample_rate, stat.channels, stat.bit_depth)
    }

    /// Whether the rate, the channel count and the bit depth are playable.
    pub fn validate(&self) -> Result<(), AudioErr> {
        if self.sample_rate == 0 {
            return Err(AudioErr::BadRate);
        }
        if !matches!(self.channels, 1 | 2 | 6) {
            return Err(AudioErr::BadChannels);
        }
        if !matches!(self.bit_depth, 16 | 24) {
            return Err(AudioErr::BadBitDepth);
        }
        Ok(())
    }

    /// Bytes in one sample of the wire format.
    pub fn bytes_per_sample(&self) -> usize {
        self.bit_depth as usize / 8
    }

    /// Bytes in one interleaved frame of the wire format.
    pub fn frame_bytes(&self) -> usize {
        self.channels as usize * self.bytes_per_sample()
    }

    /// The `format rate/channels/bits` line's value.
    pub fn tag(&self) -> String {
        format!("{}/{}/{}", self.sample_rate, self.channels, self.bit_depth)
    }
}

/// What happened to a frame handed to a full ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PushOutcome {
    /// The frame was stored.
    Pushed,
    /// The ring was full; the frame was discarded and counted.
    Overrun,
}

/// A fixed-capacity ring of interleaved PCM frames.
#[derive(Clone, Debug)]
pub struct PcmRing {
    format: PcmFormat,
    capacity: usize,
    data: Vec<i32>,
    head: usize,
    len: usize,
    underruns: u32,
    underrun_frames: u64,
    overruns: u32,
    starved: bool,
}

impl PcmRing {
    /// A ring of `capacity_frames` frames, empty.
    pub fn new(format: PcmFormat, capacity_frames: usize) -> Result<PcmRing, AudioErr> {
        format.validate()?;
        if capacity_frames == 0 {
            return Err(AudioErr::BadCapacity);
        }
        Ok(PcmRing {
            format,
            capacity: capacity_frames,
            data: vec![0; capacity_frames * format.channels as usize],
            head: 0,
            len: 0,
            underruns: 0,
            underrun_frames: 0,
            overruns: 0,
            starved: false,
        })
    }

    /// The device format.
    pub fn format(&self) -> PcmFormat {
        self.format
    }

    /// The ring's capacity in frames.
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// The frames stored now.
    pub fn available(&self) -> usize {
        self.len
    }

    /// The frames that fit without discarding.
    pub fn free(&self) -> usize {
        self.capacity - self.len
    }

    /// Whether no frame is stored.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Starvation events: a pop that found the ring empty.
    pub fn underruns(&self) -> u32 {
        self.underruns
    }

    /// Frames that were answered with silence.
    pub fn underrun_frames(&self) -> u64 {
        self.underrun_frames
    }

    /// Frames discarded because the ring was full.
    pub fn overruns(&self) -> u32 {
        self.overruns
    }

    /// Forget every stored frame, keeping the counters.
    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
        self.starved = false;
    }

    /// Store one already-scaled frame; samples are clamped to 24 bits.
    pub fn push_frame(&mut self, frame: &[i32]) -> PushOutcome {
        if frame.len() != self.format.channels as usize {
            return PushOutcome::Overrun;
        }
        if self.len == self.capacity {
            self.overruns = self.overruns.saturating_add(1);
            return PushOutcome::Overrun;
        }
        let channels = self.format.channels as usize;
        let at = (self.head + self.len) % self.capacity;
        for (channel, &sample) in frame.iter().enumerate() {
            self.data[at * channels + channel] = sample.clamp(MIN_SAMPLE, MAX_SAMPLE);
        }
        self.len += 1;
        PushOutcome::Pushed
    }

    /// Store one frame of silence.
    pub fn push_silence(&mut self) -> PushOutcome {
        let channels = self.format.channels as usize;
        self.push_frame(&[0; MAX_CHANNELS][..channels])
    }

    /// Store `frames` frames of silence, counting what does not fit.
    pub fn fill_silence(&mut self, frames: usize) {
        for _ in 0..frames {
            if self.push_silence() == PushOutcome::Overrun {
                break;
            }
        }
    }

    /// Take one frame; a starved ring answers silence and counts the
    /// event once per starvation, not once per frame.
    pub fn pop_frame(&mut self, out: &mut [i32]) -> bool {
        let channels = self.format.channels as usize;
        if self.len == 0 {
            out[..channels].fill(0);
            if !self.starved {
                self.starved = true;
                self.underruns = self.underruns.saturating_add(1);
            }
            self.underrun_frames = self.underrun_frames.saturating_add(1);
            return false;
        }
        self.starved = false;
        for (channel, sample) in out[..channels].iter_mut().enumerate() {
            *sample = self.data[self.head * channels + channel];
        }
        self.head = (self.head + 1) % self.capacity;
        self.len -= 1;
        true
    }

    /// Take up to `frames` frames, and say how many were stored.
    pub fn pop_frames(&mut self, frames: usize, out: &mut [i32]) -> usize {
        let channels = self.format.channels as usize;
        let mut taken = 0;
        for index in 0..frames.min(out.len() / channels) {
            let at = index * channels;
            self.pop_frame(&mut out[at..at + channels]);
            taken += 1;
        }
        taken
    }

    /// Append the whole frames in `bytes`, little-endian as the device
    /// reads them, and answer the bytes consumed (whole frames only).
    pub fn push_bytes(&mut self, bytes: &[u8]) -> usize {
        let frame_bytes = self.format.frame_bytes();
        let frames = bytes.len() / frame_bytes;
        let channels = self.format.channels as usize;
        let mut frame = [0i32; MAX_CHANNELS];
        for index in 0..frames {
            let start = index * frame_bytes;
            decode_frame(self.format, &bytes[start..start + frame_bytes], &mut frame);
            self.push_frame(&frame[..channels]);
        }
        frames * frame_bytes
    }

    /// Read `bytes.len()` rounded down to whole frames, using silence
    /// where the ring starves, and answer the bytes written.
    pub fn pop_bytes(&mut self, bytes: &mut [u8]) -> usize {
        let frame_bytes = self.format.frame_bytes();
        let frames = bytes.len() / frame_bytes;
        let channels = self.format.channels as usize;
        let mut frame = [0i32; MAX_CHANNELS];
        for index in 0..frames {
            self.pop_frame(&mut frame);
            let start = index * frame_bytes;
            encode_frame(self.format, &frame[..channels], &mut bytes[start..start + frame_bytes]);
        }
        frames * frame_bytes
    }

    /// The telemetry a device with this ring would report.
    pub fn stat(&self, head_hw_ns: u64, drift_ppb: i32) -> AudioStatRecord {
        AudioStatRecord {
            sample_rate: self.format.sample_rate,
            channels: self.format.channels,
            bit_depth: self.format.bit_depth,
            dac_buffered_frames: self.len as u32,
            dac_ring_capacity: self.capacity as u32,
            dac_head_hw_ns: head_hw_ns,
            cumulative_underruns: self.underruns,
            cumulative_overruns: self.overruns,
            clock_drift_ppb: drift_ppb,
            ..AudioStatRecord::default()
        }
    }
}

/// One little-endian wire sample's value on the 24-bit scale.
pub fn decode_sample(format: PcmFormat, bytes: &[u8]) -> i32 {
    match format.bit_depth {
        16 => i16::from_le_bytes([bytes[0], bytes[1]]) as i32 * 256,
        _ => {
            let value = bytes[0] as i32 | (bytes[1] as i32) << 8 | (bytes[2] as i32) << 16;
            (value << 8) >> 8
        }
    }
}

/// One 24-bit-scale sample's wire bytes.
pub fn encode_sample(format: PcmFormat, sample: i32, out: &mut [u8]) {
    let sample = sample.clamp(MIN_SAMPLE, MAX_SAMPLE);
    if format.bit_depth == 16 {
        out[..2].copy_from_slice(&((sample >> 8) as i16).to_le_bytes());
    } else {
        out[..3].copy_from_slice(&sample.to_le_bytes()[..3]);
    }
}

fn decode_frame(format: PcmFormat, bytes: &[u8], out: &mut [i32; MAX_CHANNELS]) {
    let width = format.bytes_per_sample();
    for (channel, slot) in out.iter_mut().enumerate().take(format.channels as usize) {
        *slot = decode_sample(format, &bytes[channel * width..(channel + 1) * width]);
    }
}

pub fn encode_frame(format: PcmFormat, frame: &[i32], out: &mut [u8]) {
    let width = format.bytes_per_sample();
    for (channel, &sample) in frame.iter().enumerate() {
        encode_sample(format, sample, &mut out[channel * width..(channel + 1) * width]);
    }
}
