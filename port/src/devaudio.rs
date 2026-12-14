//! devaudio — the synthetic `#A` kernel audio device core.
//!
//! The tree is `/dev/audio`, `/dev/audioctl` and `/dev/audiostat`.  PCM
//! bytes written to `/dev/audio` are committed to a frame-aligned DMA ring;
//! `/dev/audioctl` carries the Plan 9 control verbs; `/dev/audiostat`
//! carries the fixed 64-byte `"R9AUSTAT"` record and its §2.2 text form.
//!
//! The hardware side is an [`AudioDmaBackend`] seam.  A VirtIO-Sound, HDA
//! or AC97 driver supplies the DMA service and capture implementation; the
//! host tests drive a deterministic mock.  This module owns the ring, the
//! format state and every telemetry counter, so the wire record is
//! independent of the transport.
//!
//! The record is encoded field by field with little-endian byte slices.
//! There is no `#[repr(C, packed)]` and no `unsafe`: the 62 declared bytes
//! plus the two closing zero bytes are written at fixed offsets.

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, OMASK, ORDWR, OREAD, OWRITE, Qid};
use crate::mcslock::{Lock, LockNode};

/// The device-table index this core takes in namec's `#A` arm.
pub use crate::dat::DEV_AUDIO;

const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

pub const NODE_ROOT: u8 = 0x00;
pub const NODE_AUDIO: u8 = 0x01;
pub const NODE_AUDIOCTL: u8 = 0x02;
pub const NODE_AUDIOSTAT: u8 = 0x03;

/// The one-controller qid path packing (node byte only; a future
/// multi-controller instance number rides in the high 24 bits).
pub const fn qid_path(instance: u32, node_type: u8) -> u64 {
    (((instance & 0x00FF_FFFF) as u64) << 8) | ((node_type as u64) & 0xFF)
}

pub const fn qid_instance(path: u64) -> u32 {
    ((path >> 8) & 0x00FF_FFFF) as u32
}

pub const fn qid_node(path: u64) -> u8 {
    (path & 0xFF) as u8
}

// ---------------------------------------------------------------------------
// PCM format
// ---------------------------------------------------------------------------

pub const MIN_RATE: u32 = 8_000;
pub const MAX_RATE: u32 = 192_000;
pub const DEFAULT_RATE: u32 = 48_000;
pub const DEFAULT_CHANNELS: u8 = 2;
pub const DEFAULT_BIT_DEPTH: u8 = 16;

/// The channel counts `#A` serves: mono, stereo, 5.1.
pub const CHANNEL_COUNTS: [u8; 3] = [1, 2, 6];
/// The PCM sample widths `#A` serves.
pub const BIT_DEPTHS: [u8; 2] = [16, 24];

pub const VOLUME_MAX: u8 = 100;
pub const DEFAULT_VOLUME: u8 = 80;
pub const DEFAULT_RING_FRAMES: u32 = 9_600;
pub const MAX_RING_FRAMES: u32 = 1 << 20;

/// The streaming format of one `#A` controller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcmFormat {
    pub sample_rate: u32,
    pub channels: u8,
    pub bit_depth: u8,
}

impl Default for PcmFormat {
    fn default() -> Self {
        PcmFormat {
            sample_rate: DEFAULT_RATE,
            channels: DEFAULT_CHANNELS,
            bit_depth: DEFAULT_BIT_DEPTH,
        }
    }
}

impl PcmFormat {
    /// A format the DAC will run, or the reason it will not.
    pub const fn new(sample_rate: u32, channels: u8, bit_depth: u8) -> Result<PcmFormat> {
        if sample_rate < MIN_RATE || sample_rate > MAX_RATE {
            return Err("devaudio: sample rate out of range");
        }
        let mut valid_channels = false;
        let mut i = 0;
        while i < CHANNEL_COUNTS.len() {
            if CHANNEL_COUNTS[i] == channels {
                valid_channels = true;
            }
            i += 1;
        }
        if !valid_channels {
            return Err("devaudio: channels must be 1, 2 or 6");
        }
        if bit_depth != 16 && bit_depth != 24 {
            return Err("devaudio: bit depth must be 16 or 24");
        }
        Ok(PcmFormat { sample_rate, channels, bit_depth })
    }

    /// Bytes in one sample of one channel.
    pub const fn bytes_per_sample(self) -> usize {
        (self.bit_depth / 8) as usize
    }

    /// Bytes in one frame (every channel's sample).
    pub const fn frame_bytes(self) -> usize {
        self.channels as usize * self.bytes_per_sample()
    }
}

// ---------------------------------------------------------------------------
// DMA seam
// ---------------------------------------------------------------------------

/// What one DMA scheduling interval did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DmaProgress {
    /// Frames the DAC consumed from the committed ring.
    pub consumed_frames: u32,
    /// Frames the DAC needed but the ring could not supply.
    pub starved_frames: u32,
    /// The backend's monotonic hardware timestamp for this boundary, ns.
    pub hw_time_ns: u64,
    /// The measured oscillator skew at this boundary, parts per billion.
    pub drift_ppb: i32,
}

/// The committed PCM a backend may hand to the DAC.  The ring is
/// circular, so its contents are at most two contiguous windows in
/// presentation order: `head` then `tail`.
#[derive(Clone, Copy, Debug)]
pub struct DmaWindow<'a> {
    pub head: &'a [u8],
    pub tail: &'a [u8],
}

impl<'a> DmaWindow<'a> {
    pub const fn new(head: &'a [u8], tail: &'a [u8]) -> Self {
        DmaWindow { head, tail }
    }

    /// Committed whole frames in the window.
    pub fn frames(&self, format: PcmFormat) -> u32 {
        ((self.head.len() + self.tail.len()) / format.frame_bytes()) as u32
    }

    pub fn is_empty(&self) -> bool {
        self.head.is_empty() && self.tail.is_empty()
    }
}

/// The transport a `#A` controller runs over.  A real driver hands the
/// window's bytes to the descriptor ring and reports how many frames the
/// DAC took; the host tests use a deterministic mock.  Implementations
/// must be safe and may not retain the window past the call.
pub trait AudioDmaBackend {
    /// Let the DMA engine reach its next boundary, consuming at most the
    /// window's committed frames.
    fn service(&mut self, pcm: DmaWindow<'_>, format: PcmFormat) -> Result<DmaProgress>;

    /// Fill `buf` with captured PCM in `format`.  Returns the byte count
    /// written, which must be a whole number of frames.  Capture is
    /// optional; the default supplies no microphone.
    fn capture(&mut self, _buf: &mut [u8], _format: PcmFormat) -> Result<u64> {
        Ok(0)
    }
}

impl<T: AudioDmaBackend + ?Sized> AudioDmaBackend for alloc::boxed::Box<T> {
    fn service(&mut self, pcm: DmaWindow<'_>, format: PcmFormat) -> Result<DmaProgress> {
        (**self).service(pcm, format)
    }

    fn capture(&mut self, buf: &mut [u8], format: PcmFormat) -> Result<u64> {
        (**self).capture(buf, format)
    }
}

// ---------------------------------------------------------------------------
// The `/dev/audiostat` record
// ---------------------------------------------------------------------------

/// `"R9AUSTAT"`: the eight bytes every record begins with.
pub const MAGIC: [u8; 8] = *b"R9AUSTAT";
/// The protocol version this codec speaks.
pub const VERSION: u16 = 1;
/// The fixed binary record length.
pub const RECORD_LEN: usize = 64;
/// The declared reserved field length.
pub const RESERVED_LEN: usize = 18;
/// The two zero bytes closing the 64-byte boundary.
pub const TAIL_LEN: usize = 2;

pub const OFF_MAGIC: usize = 0;
pub const OFF_VERSION: usize = 8;
pub const OFF_SAMPLE_RATE: usize = 10;
pub const OFF_CHANNELS: usize = 14;
pub const OFF_BIT_DEPTH: usize = 15;
pub const OFF_BUFFERED_FRAMES: usize = 16;
pub const OFF_RING_CAPACITY: usize = 20;
pub const OFF_HEAD_HW_NS: usize = 24;
pub const OFF_UNDERRUNS: usize = 32;
pub const OFF_OVERRUNS: usize = 36;
pub const OFF_DRIFT_PPB: usize = 40;
pub const OFF_RESERVED: usize = 44;
pub const OFF_TAIL: usize = 62;

/// One kernel audio endpoint's telemetry, as `/dev/audiostat` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioStatRecord {
    /// `"R9AUSTAT"`.
    pub magic: [u8; 8],
    /// Protocol version, 1.
    pub version: u16,
    /// Frames per second.
    pub sample_rate: u32,
    /// 1 (mono), 2 (stereo) or 6 (5.1).
    pub channels: u8,
    /// 16 or 24 bit PCM.
    pub bit_depth: u8,
    /// Frames committed to the DMA ring but not yet played.
    pub dac_buffered_frames: u32,
    /// The DMA ring's capacity in frames.
    pub dac_ring_capacity: u32,
    /// Monotonic time of the last DMA interrupt, in nanoseconds.
    pub dac_head_hw_ns: u64,
    /// Hardware buffer starvation events.
    pub cumulative_underruns: u32,
    /// Frames discarded because the DMA ring overflowed.
    pub cumulative_overruns: u32,
    /// Measured oscillator skew, parts per billion.
    pub clock_drift_ppb: i32,
    /// Reserved; zero on the wire.
    pub _reserved: [u8; RESERVED_LEN],
}

impl Default for AudioStatRecord {
    fn default() -> Self {
        AudioStatRecord {
            magic: MAGIC,
            version: VERSION,
            sample_rate: DEFAULT_RATE,
            channels: DEFAULT_CHANNELS,
            bit_depth: DEFAULT_BIT_DEPTH,
            dac_buffered_frames: 0,
            dac_ring_capacity: 0,
            dac_head_hw_ns: 0,
            cumulative_underruns: 0,
            cumulative_overruns: 0,
            clock_drift_ppb: 0,
            _reserved: [0; RESERVED_LEN],
        }
    }
}

impl AudioStatRecord {
    /// A record for one format, with the counters at zero.
    pub fn new(sample_rate: u32, channels: u8, bit_depth: u8) -> Self {
        AudioStatRecord { sample_rate, channels, bit_depth, ..AudioStatRecord::default() }
    }

    /// The 64 bytes the wire carries, all fields little-endian.
    pub fn to_bytes(&self) -> [u8; RECORD_LEN] {
        let mut out = [0u8; RECORD_LEN];
        out[OFF_MAGIC..OFF_MAGIC + 8].copy_from_slice(&self.magic);
        out[OFF_VERSION..OFF_VERSION + 2].copy_from_slice(&self.version.to_le_bytes());
        out[OFF_SAMPLE_RATE..OFF_SAMPLE_RATE + 4].copy_from_slice(&self.sample_rate.to_le_bytes());
        out[OFF_CHANNELS] = self.channels;
        out[OFF_BIT_DEPTH] = self.bit_depth;
        out[OFF_BUFFERED_FRAMES..OFF_BUFFERED_FRAMES + 4]
            .copy_from_slice(&self.dac_buffered_frames.to_le_bytes());
        out[OFF_RING_CAPACITY..OFF_RING_CAPACITY + 4]
            .copy_from_slice(&self.dac_ring_capacity.to_le_bytes());
        out[OFF_HEAD_HW_NS..OFF_HEAD_HW_NS + 8].copy_from_slice(&self.dac_head_hw_ns.to_le_bytes());
        out[OFF_UNDERRUNS..OFF_UNDERRUNS + 4]
            .copy_from_slice(&self.cumulative_underruns.to_le_bytes());
        out[OFF_OVERRUNS..OFF_OVERRUNS + 4]
            .copy_from_slice(&self.cumulative_overruns.to_le_bytes());
        out[OFF_DRIFT_PPB..OFF_DRIFT_PPB + 4].copy_from_slice(&self.clock_drift_ppb.to_le_bytes());
        out[OFF_RESERVED..OFF_RESERVED + RESERVED_LEN].copy_from_slice(&self._reserved);
        // OFF_TAIL..RECORD_LEN stays zero.
        out
    }

    /// Decode a 64-byte wire image; the magic and version are checked.
    pub fn from_bytes(bytes: &[u8; RECORD_LEN]) -> Result<AudioStatRecord> {
        if bytes[OFF_MAGIC..OFF_MAGIC + 8] != MAGIC {
            return Err("devaudio: bad audiostat magic");
        }
        let version =
            u16::from_le_bytes(bytes[OFF_VERSION..OFF_VERSION + 2].try_into().expect("2"));
        if version != VERSION {
            return Err("devaudio: unsupported audiostat version");
        }
        let mut reserved = [0u8; RESERVED_LEN];
        reserved.copy_from_slice(&bytes[OFF_RESERVED..OFF_RESERVED + RESERVED_LEN]);
        Ok(AudioStatRecord {
            magic: MAGIC,
            version,
            sample_rate: u32::from_le_bytes(
                bytes[OFF_SAMPLE_RATE..OFF_SAMPLE_RATE + 4].try_into().expect("4"),
            ),
            channels: bytes[OFF_CHANNELS],
            bit_depth: bytes[OFF_BIT_DEPTH],
            dac_buffered_frames: u32::from_le_bytes(
                bytes[OFF_BUFFERED_FRAMES..OFF_BUFFERED_FRAMES + 4].try_into().expect("4"),
            ),
            dac_ring_capacity: u32::from_le_bytes(
                bytes[OFF_RING_CAPACITY..OFF_RING_CAPACITY + 4].try_into().expect("4"),
            ),
            dac_head_hw_ns: u64::from_le_bytes(
                bytes[OFF_HEAD_HW_NS..OFF_HEAD_HW_NS + 8].try_into().expect("8"),
            ),
            cumulative_underruns: u32::from_le_bytes(
                bytes[OFF_UNDERRUNS..OFF_UNDERRUNS + 4].try_into().expect("4"),
            ),
            cumulative_overruns: u32::from_le_bytes(
                bytes[OFF_OVERRUNS..OFF_OVERRUNS + 4].try_into().expect("4"),
            ),
            clock_drift_ppb: i32::from_le_bytes(
                bytes[OFF_DRIFT_PPB..OFF_DRIFT_PPB + 4].try_into().expect("4"),
            ),
            _reserved: reserved,
        })
    }

    /// The queued audio's duration in nanoseconds.
    pub fn buffered_ns(&self) -> u64 {
        if self.sample_rate == 0 {
            return 0;
        }
        (self.dac_buffered_frames as u64 * 1_000_000_000) / self.sample_rate as u64
    }

    /// The text form of §2.2, a line per diagnostic.
    pub fn format_text(&self) -> String {
        let millis = if self.sample_rate == 0 {
            0.0
        } else {
            self.dac_buffered_frames as f64 * 1000.0 / self.sample_rate as f64
        };
        format!(
            "format {}/{}/{}\nbuffered_frames {}\nbuffered_ms {:.3}\nring_capacity {}\n\
             hw_time_ns {}\nunderruns {}\noverruns {}\ndrift_ppb {:+}\n",
            self.sample_rate,
            self.channels,
            self.bit_depth,
            self.dac_buffered_frames,
            millis,
            self.dac_ring_capacity,
            self.dac_head_hw_ns,
            self.cumulative_underruns,
            self.cumulative_overruns,
            self.clock_drift_ppb,
        )
    }
}

// ---------------------------------------------------------------------------
// Settings and the DMA ring
// ---------------------------------------------------------------------------

/// The readable `/dev/audioctl` state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioSettings {
    pub format: PcmFormat,
    pub volume_left: u8,
    pub volume_right: u8,
    pub muted: bool,
}

impl Default for AudioSettings {
    fn default() -> Self {
        AudioSettings {
            format: PcmFormat::default(),
            volume_left: DEFAULT_VOLUME,
            volume_right: DEFAULT_VOLUME,
            muted: false,
        }
    }
}

impl AudioSettings {
    /// The current settings in the control verb syntax.
    pub fn ctl_text(&self) -> String {
        format!(
            "speed {}\nchannels {}\nbits {}\nvolume {} {}\nmute {}\n",
            self.format.sample_rate,
            self.format.channels,
            self.format.bit_depth,
            self.volume_left,
            self.volume_right,
            u8::from(self.muted),
        )
    }
}

/// A byte ring whose unit is the frame, not the byte.
struct PcmRing {
    buf: Vec<u8>,
    head: usize,
    filled: usize,
    frames: u32,
    frame_bytes: usize,
}

impl PcmRing {
    fn new(frames: u32, format: PcmFormat) -> Result<Self> {
        if frames == 0 || frames > MAX_RING_FRAMES {
            return Err("devaudio: ring frame count out of range");
        }
        let frame_bytes = format.frame_bytes();
        let bytes = frames as usize * frame_bytes;
        Ok(PcmRing { buf: vec![0u8; bytes], head: 0, filled: 0, frames, frame_bytes })
    }

    fn reconfigure(&mut self, format: PcmFormat) {
        self.frame_bytes = format.frame_bytes();
        self.buf = vec![0u8; self.frames as usize * self.frame_bytes];
        self.clear();
    }

    fn clear(&mut self) {
        self.head = 0;
        self.filled = 0;
    }

    fn frames(&self) -> u32 {
        (self.filled / self.frame_bytes) as u32
    }

    /// The committed bytes in presentation order, as at most two windows.
    fn window(&self) -> DmaWindow<'_> {
        if self.filled == 0 {
            return DmaWindow::new(&[], &[]);
        }
        let first = core::cmp::min(self.filled, self.buf.len() - self.head);
        let head = &self.buf[self.head..self.head + first];
        let tail = if first < self.filled { &self.buf[..self.filled - first] } else { &[] };
        DmaWindow::new(head, tail)
    }

    /// Commit whole frames, returning how many fit; the rest were dropped
    /// by the caller and counted as overruns.
    fn push(&mut self, data: &[u8]) -> u32 {
        let free = self.buf.len() - self.filled;
        let n = core::cmp::min(data.len(), free) / self.frame_bytes * self.frame_bytes;
        let cap = self.buf.len();
        let start = (self.head + self.filled) % cap;
        let first = core::cmp::min(n, cap - start);
        self.buf[start..start + first].copy_from_slice(&data[..first]);
        if first < n {
            self.buf[..n - first].copy_from_slice(&data[first..n]);
        }
        self.filled += n;
        (n / self.frame_bytes) as u32
    }

    fn drain_frames(&mut self, frames: u32) {
        let frames = core::cmp::min(frames, self.frames());
        let bytes = frames as usize * self.frame_bytes;
        self.head = (self.head + bytes) % self.buf.len();
        self.filled -= bytes;
    }
}

// ---------------------------------------------------------------------------
// The synthetic device
// ---------------------------------------------------------------------------

/// The synthetic `#A` device.
pub struct AudioDevice<B: AudioDmaBackend> {
    backend: B,
    settings: AudioSettings,
    ring: PcmRing,
    stat_text_mode: bool,
    capture_enabled: bool,
    dac_head_hw_ns: u64,
    cumulative_underruns: u32,
    cumulative_overruns: u32,
    clock_drift_ppb: i32,
}

impl<B: AudioDmaBackend> AudioDevice<B> {
    /// A 48 kHz, 16-bit stereo controller with the default 200 ms ring.
    pub fn new(backend: B) -> Self {
        AudioDevice::with_settings(backend, AudioSettings::default(), DEFAULT_RING_FRAMES)
            .expect("the default audio format and ring are valid")
    }

    /// A controller with explicit settings and ring depth.
    pub fn with_settings(backend: B, settings: AudioSettings, ring_frames: u32) -> Result<Self> {
        PcmFormat::new(
            settings.format.sample_rate,
            settings.format.channels,
            settings.format.bit_depth,
        )?;
        if settings.volume_left > VOLUME_MAX || settings.volume_right > VOLUME_MAX {
            return Err("devaudio: volume out of range");
        }
        let ring = PcmRing::new(ring_frames, settings.format)?;
        Ok(AudioDevice {
            backend,
            settings,
            ring,
            stat_text_mode: false,
            capture_enabled: false,
            dac_head_hw_ns: 0,
            cumulative_underruns: 0,
            cumulative_overruns: 0,
            clock_drift_ppb: 0,
        })
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn format(&self) -> PcmFormat {
        self.settings.format
    }

    pub fn settings(&self) -> AudioSettings {
        self.settings
    }

    pub fn buffered_frames(&self) -> u32 {
        self.ring.frames()
    }

    pub fn ring_capacity_frames(&self) -> u32 {
        self.ring.frames
    }

    pub fn dac_head_hw_ns(&self) -> u64 {
        self.dac_head_hw_ns
    }

    pub fn cumulative_underruns(&self) -> u32 {
        self.cumulative_underruns
    }

    pub fn cumulative_overruns(&self) -> u32 {
        self.cumulative_overruns
    }

    pub fn clock_drift_ppb(&self) -> i32 {
        self.clock_drift_ppb
    }

    /// Whether `/dev/audio` accepts capture reads.
    pub fn capture_enabled(&self) -> bool {
        self.capture_enabled
    }

    pub fn set_capture_enabled(&mut self, enabled: bool) {
        self.capture_enabled = enabled;
    }

    /// Whether `/dev/audiostat` reads as text rather than the binary record.
    pub fn stat_text_mode(&self) -> bool {
        self.stat_text_mode
    }

    pub fn set_stat_text_mode(&mut self, text: bool) {
        self.stat_text_mode = text;
    }

    /// The current telemetry record.
    pub fn stat_record(&self) -> AudioStatRecord {
        AudioStatRecord {
            magic: MAGIC,
            version: VERSION,
            sample_rate: self.settings.format.sample_rate,
            channels: self.settings.format.channels,
            bit_depth: self.settings.format.bit_depth,
            dac_buffered_frames: self.ring.frames(),
            dac_ring_capacity: self.ring.frames,
            dac_head_hw_ns: self.dac_head_hw_ns,
            cumulative_underruns: self.cumulative_underruns,
            cumulative_overruns: self.cumulative_overruns,
            clock_drift_ppb: self.clock_drift_ppb,
            _reserved: [0; RESERVED_LEN],
        }
    }

    /// The exact 64 bytes `/dev/audiostat` serves in binary mode.
    pub fn audiostat_bytes(&self) -> [u8; RECORD_LEN] {
        self.stat_record().to_bytes()
    }

    /// The §2.2 text status view.
    pub fn audiostat_text(&self) -> String {
        self.stat_record().format_text()
    }

    /// Run one DMA scheduling interval.  A starvation boundary increments
    /// the underrun event count; the hardware timestamp is kept monotonic.
    pub fn pump(&mut self) -> Result<DmaProgress> {
        let available = self.ring.frames();
        let format = self.settings.format;
        let mut progress = self.backend.service(self.ring.window(), format)?;
        if progress.consumed_frames > available {
            progress.starved_frames =
                progress.starved_frames.saturating_add(progress.consumed_frames - available);
            progress.consumed_frames = available;
        }
        self.ring.drain_frames(progress.consumed_frames);
        if progress.starved_frames > 0 {
            self.cumulative_underruns = self.cumulative_underruns.saturating_add(1);
        }
        self.dac_head_hw_ns = self.dac_head_hw_ns.max(progress.hw_time_ns);
        self.clock_drift_ppb = progress.drift_ppb;
        Ok(progress)
    }

    /// Commit streaming PCM.  A short write reports the committed bytes;
    /// every frame that did not fit is counted in `cumulative_overruns`.
    pub fn write_audio(&mut self, buf: &[u8]) -> Result<u64> {
        let frame_bytes = self.settings.format.frame_bytes();
        if !buf.len().is_multiple_of(frame_bytes) {
            return Err("devaudio: PCM write is not frame aligned");
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let wanted = buf.len() / frame_bytes;
        let accepted = self.ring.push(buf);
        let dropped = wanted - accepted as usize;
        if dropped > 0 {
            self.cumulative_overruns = self.cumulative_overruns.saturating_add(dropped as u32);
        }
        Ok((accepted as usize * frame_bytes) as u64)
    }

    /// Capture PCM through the backend, when capture is enabled.
    pub fn read_audio(&mut self, buf: &mut [u8]) -> Result<u64> {
        if !self.capture_enabled {
            return Err("devaudio: capture is not enabled");
        }
        let frame_bytes = self.settings.format.frame_bytes();
        let frames = buf.len() / frame_bytes;
        if frames == 0 {
            return Ok(0);
        }
        let n = self.backend.capture(&mut buf[..frames * frame_bytes], self.settings.format)?;
        let n = core::cmp::min(n, (frames * frame_bytes) as u64) as usize;
        Ok((n / frame_bytes * frame_bytes) as u64)
    }

    /// Parse and apply `/dev/audioctl` verbs.  The whole buffer is
    /// validated before any setting changes.
    pub fn apply_ctl(&mut self, buf: &[u8]) -> Result<()> {
        let text = core::str::from_utf8(buf).map_err(|_| "devaudio: audioctl is not UTF-8")?;
        let before = self.settings;
        let mut next = self.settings;
        let mut flush = false;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut words = line.split_ascii_whitespace();
            let verb = words.next().ok_or("devaudio: empty audioctl verb")?;
            match verb {
                "speed" => {
                    let rate = parse_u32(words.next())?;
                    next.format =
                        PcmFormat::new(rate, next.format.channels, next.format.bit_depth)?;
                    no_more(&mut words)?;
                }
                "channels" => {
                    let channels = parse_u32(words.next())?;
                    let channels = u8::try_from(channels)
                        .map_err(|_| "devaudio: channels must be 1, 2 or 6")?;
                    next.format =
                        PcmFormat::new(next.format.sample_rate, channels, next.format.bit_depth)?;
                    no_more(&mut words)?;
                }
                "bits" => {
                    let bits = parse_u32(words.next())?;
                    let bits =
                        u8::try_from(bits).map_err(|_| "devaudio: bit depth must be 16 or 24")?;
                    next.format =
                        PcmFormat::new(next.format.sample_rate, next.format.channels, bits)?;
                    no_more(&mut words)?;
                }
                "volume" => {
                    let left = parse_u32(words.next())?;
                    let right = match words.next() {
                        Some(word) => parse_u32(Some(word))?,
                        None => left,
                    };
                    let left = u8::try_from(left).map_err(|_| "devaudio: volume out of range")?;
                    let right = u8::try_from(right).map_err(|_| "devaudio: volume out of range")?;
                    if left > VOLUME_MAX || right > VOLUME_MAX {
                        return Err("devaudio: volume out of range");
                    }
                    next.volume_left = left;
                    next.volume_right = right;
                    no_more(&mut words)?;
                }
                "mute" => {
                    let value = parse_u32(words.next())?;
                    next.muted = match value {
                        0 => false,
                        1 => true,
                        _ => return Err("devaudio: mute is 0 or 1"),
                    };
                    no_more(&mut words)?;
                }
                "reset" => {
                    no_more(&mut words)?;
                    next = AudioSettings::default();
                    flush = true;
                }
                _ => return Err("devaudio: unknown audioctl verb"),
            }
        }
        self.settings = next;
        if flush || self.settings.format != before.format {
            self.ring.reconfigure(self.settings.format);
        }
        Ok(())
    }

    /// The text `/dev/audioctl` serves.
    pub fn audiocontrol_text(&self) -> String {
        self.settings.ctl_text()
    }

    // -- tree ---------------------------------------------------------------

    /// The `#A` root, a directory holding the three files.
    pub fn attach(&self) -> Chan {
        let mut c =
            Chan::new(DEV_AUDIO, Qid { path: qid_path(0, NODE_ROOT), vers: 0, typ: QTDIR }, 0);
        c.path = Vec::from(&b"#A"[..]);
        c
    }

    /// Walk one of `audio`, `audioctl` or `audiostat`.
    pub fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR || qid_node(c.qid.path) != NODE_ROOT {
            return Err("devaudio: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devaudio: walk takes a single name component");
        }
        let node = match name {
            b"audio" => NODE_AUDIO,
            b"audioctl" => NODE_AUDIOCTL,
            b"audiostat" => NODE_AUDIOSTAT,
            _ => return Err("devaudio: no such file"),
        };
        let mut nc = Chan::new(DEV_AUDIO, Qid { path: qid_path(0, node), vers: 0, typ: QTFILE }, 0);
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    }

    /// Open a walked chan with the modes its node permits.
    pub fn open(&self, c: &Chan, mode: u32) -> Result<Chan> {
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devaudio: directory is read-only")
            };
        }
        match qid_node(c.qid.path) {
            NODE_AUDIO => {
                let capture = access == OREAD && self.capture_enabled;
                if access != OWRITE && access != ORDWR && !capture {
                    return Err("devaudio: audio opens OWRITE or ORDWR");
                }
            }
            NODE_AUDIOCTL => {
                if access != OREAD && access != OWRITE && access != ORDWR {
                    return Err("devaudio: audioctl opens OREAD, OWRITE or ORDWR");
                }
            }
            NODE_AUDIOSTAT => {
                if access != OREAD && access != ORDWR {
                    return Err("devaudio: audiostat opens OREAD or ORDWR");
                }
            }
            _ => return Err("devaudio: not a file"),
        }
        let mut nc = c.dup();
        nc.mode = mode;
        Ok(nc)
    }

    // -- reads and writes ---------------------------------------------------

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        let node = qid_node(c.qid.path);
        match node {
            NODE_AUDIO => self.read_audio(buf),
            NODE_AUDIOCTL => {
                let text = self.audiocontrol_text();
                let n = copy_window(text.as_bytes(), buf, eff_offset);
                c.offset = eff_offset.saturating_add(n);
                Ok(n)
            }
            NODE_AUDIOSTAT => {
                let n = if self.stat_text_mode {
                    let text = self.audiostat_text();
                    copy_window(text.as_bytes(), buf, eff_offset)
                } else {
                    copy_window(&self.audiostat_bytes(), buf, eff_offset)
                };
                c.offset = eff_offset.saturating_add(n);
                Ok(n)
            }
            _ => Err("devaudio: file is not readable"),
        }
    }

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        match qid_node(c.qid.path) {
            NODE_AUDIO => self.write_audio(buf),
            NODE_AUDIOCTL => {
                self.apply_ctl(buf)?;
                Ok(buf.len() as u64)
            }
            NODE_AUDIOSTAT => Err("devaudio: audiostat is read-only"),
            _ => Err("devaudio: file is not writable"),
        }
    }

    /// The stat(5) record for one node.
    pub fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_ROOT => b"#A",
            NODE_AUDIO => b"audio",
            NODE_AUDIOCTL => b"audioctl",
            NODE_AUDIOSTAT => b"audiostat",
            _ => return Err("devaudio: stat of unknown file"),
        };
        let need = 41 + (2 + name.len()) + 3 * (2 + 6);
        if sb.len() < need {
            return Err("devaudio: stat buffer too small");
        }
        let mode = if dir { 0x8000_0000 | 0o555 } else { 0o666 };
        let mut w = crate::dat::StatWriter::new(sb);
        w.u16(0);
        w.u32(DEV_AUDIO as u32);
        w.u8(if dir { QTDIR } else { QTFILE });
        w.u32(c.qid.vers);
        w.u64(c.qid.path);
        w.u32(mode);
        w.u32(0);
        w.u32(0);
        w.u64(0);
        w.string(name);
        w.string(b"glenda");
        w.string(b"glenda");
        w.string(b"glenda");
        Ok(w.finish())
    }
}

fn copy_window(bytes: &[u8], buf: &mut [u8], offset: u64) -> u64 {
    let Ok(start) = usize::try_from(offset) else {
        return 0;
    };
    if start >= bytes.len() {
        return 0;
    }
    let n = core::cmp::min(buf.len(), bytes.len() - start);
    buf[..n].copy_from_slice(&bytes[start..start + n]);
    n as u64
}

fn parse_u32(word: Option<&str>) -> Result<u32> {
    word.ok_or("devaudio: missing audioctl argument")?
        .parse()
        .map_err(|_| "devaudio: bad decimal audioctl argument")
}

fn no_more(words: &mut core::str::SplitAsciiWhitespace<'_>) -> Result<()> {
    if words.next().is_some() {
        return Err("devaudio: trailing audioctl argument");
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The live device: namec's `#A` arms and the arch bind's publication.
// ---------------------------------------------------------------------------

/// The live backend object, type-erased so the portable device core owns
/// it while the arch's VirtIO-Sound queues stay behind [`AudioDmaBackend`].
type LiveBackend = alloc::boxed::Box<dyn AudioDmaBackend>;

static LIVE_AUDIO: Lock<Option<AudioDevice<LiveBackend>>> = Lock::new("devaudio", None);

/// Publish the arch's bound VirtIO-Sound backend as the live `#A`
/// device.  Boot context, once; a second publication is a boot bug.
pub fn publish_live(backend: LiveBackend) -> Result<()> {
    let device = AudioDevice::new(backend);
    let node = LockNode::new();
    let mut guard = LIVE_AUDIO.lock(&node);
    if guard.is_some() {
        return Err("devaudio: live backend published twice");
    }
    *guard = Some(device);
    Ok(())
}

/// Whether a live backend is published.
pub fn live_bound() -> bool {
    let node = LockNode::new();
    LIVE_AUDIO.lock(&node).is_some()
}

fn live_device<R>(f: impl FnOnce(&mut AudioDevice<LiveBackend>) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_AUDIO.lock(&node);
    let Some(device) = guard.as_mut() else {
        return Err("devaudio: no VirtIO-Sound bound (#A)");
    };
    f(device)
}

/// `#A`'s attach (namec's registry arm).
pub fn attach() -> Result<Chan> {
    live_device(|device| Ok(device.attach()))
}

/// One walk component.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    live_device(|device| device.walk(c, name))
}

/// Open a walked node.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    live_device(|device| device.open(c, mode))
}

/// Read a node at an offset.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    live_device(|device| device.read(c, buf, offset))
}

/// Write a node at an offset.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    live_device(|device| {
        let n = device.write(c, buf, offset)?;
        // The live DMA engine advances on the write: one scheduling
        // interval per committed period.
        if n > 0 {
            device.pump()?;
        }
        Ok(n)
    })
}

/// Stat a node.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    live_device(|device| device.stat(c, sb))
}

/// Advance the live ring one DMA interval (the arch timer's poll hook).
pub fn pump() -> Result<DmaProgress> {
    live_device(|device| device.pump())
}

/// The boot self-check the audio gate asserts: `#A/audiostat` serves the
/// 64-byte `"R9AUSTAT"` record.
pub fn boot_check() -> Result<()> {
    let bytes = live_device(|device| {
        let root = device.attach();
        let stat = device.walk(&root, b"audiostat")?;
        let mut stat = device.open(&stat, OREAD)?;
        let mut buf = [0u8; RECORD_LEN];
        let n = device.read(&mut stat, &mut buf, 0)?;
        if n != RECORD_LEN as u64 {
            return Err("devaudio: audiostat short read");
        }
        if buf[..8] != MAGIC {
            return Err("devaudio: audiostat magic mismatch");
        }
        Ok(buf)
    })?;
    debug_assert_eq!(bytes[..8], MAGIC);
    crate::println!("devaudio: #A/audiostat \"R9AUSTAT\" 64 bytes ok");
    Ok(())
}
