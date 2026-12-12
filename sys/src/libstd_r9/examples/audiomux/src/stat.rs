//! The `/dev/audiostat` record: the 64-byte binary wire format and its
//! text form (`docs/r9-network-audio.md` §2).
//!
//! The fields are laid out little-endian in the order the specification
//! gives them. There is no `#[repr(C, packed)]`: packing would make every
//! field read an `unsafe` operation, so the record is an ordinary Rust
//! value and [`AudioStatRecord::to_bytes`] / [`AudioStatRecord::from_bytes`]
//! are the codec. The declared fields take 62 bytes; the wire record is
//! 64, so the last two bytes are zero padding.

use std::fmt;

/// `"R9AUSTAT"`: the eight bytes every record begins with.
pub const MAGIC: [u8; 8] = *b"R9AUSTAT";

/// The protocol version this codec speaks.
pub const VERSION: u16 = 1;

/// The fixed binary record: 64 bytes.
pub const RECORD_LEN: usize = 64;

/// The declared reserved field: 18 bytes.
pub const RESERVED_LEN: usize = 18;

/// The two zero bytes that close the 64-byte boundary after the fields.
pub const TAIL_LEN: usize = 2;

/// `magic[8]` at offset 0.
pub const OFF_MAGIC: usize = 0;
/// `version[2]` at offset 8.
pub const OFF_VERSION: usize = 8;
/// `sample_rate[4]` at offset 10.
pub const OFF_SAMPLE_RATE: usize = 10;
/// `channels[1]` at offset 14.
pub const OFF_CHANNELS: usize = 14;
/// `bit_depth[1]` at offset 15.
pub const OFF_BIT_DEPTH: usize = 15;
/// `dac_buffered_frames[4]` at offset 16.
pub const OFF_BUFFERED_FRAMES: usize = 16;
/// `dac_ring_capacity[4]` at offset 20.
pub const OFF_RING_CAPACITY: usize = 20;
/// `dac_head_hw_ns[8]` at offset 24.
pub const OFF_HEAD_HW_NS: usize = 24;
/// `cumulative_underruns[4]` at offset 32.
pub const OFF_UNDERRUNS: usize = 32;
/// `cumulative_overruns[4]` at offset 36.
pub const OFF_OVERRUNS: usize = 36;
/// `clock_drift_ppb[4]` at offset 40.
pub const OFF_DRIFT_PPB: usize = 40;
/// `_reserved[18]` at offset 44.
pub const OFF_RESERVED: usize = 44;
/// The two closing zero bytes at offset 62.
pub const OFF_TAIL: usize = 62;

/// Why a record was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioErr {
    /// The first eight bytes are not `"R9AUSTAT"`.
    BadMagic,
    /// The version is not [`VERSION`].
    BadVersion,
    /// A byte slice is shorter than [`RECORD_LEN`].
    BadLength,
    /// The text form is not a whole set of key/value diagnostics.
    BadText,
    /// A sample rate of zero, or one the engine will not run.
    BadRate,
    /// A channel count other than 1, 2 or 6.
    BadChannels,
    /// A bit depth other than 16 or 24.
    BadBitDepth,
    /// A zero-capacity ring.
    BadCapacity,
}

impl fmt::Display for AudioErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            AudioErr::BadMagic => "audiostat: bad magic",
            AudioErr::BadVersion => "audiostat: unsupported version",
            AudioErr::BadLength => "audiostat: record shorter than 64 bytes",
            AudioErr::BadText => "audiostat: malformed text status",
            AudioErr::BadRate => "audio: bad sample rate",
            AudioErr::BadChannels => "audio: channels must be 1, 2 or 6",
            AudioErr::BadBitDepth => "audio: bit depth must be 16 or 24",
            AudioErr::BadCapacity => "audio: zero-capacity buffer",
        })
    }
}

impl std::error::Error for AudioErr {}

impl fmt::Display for AudioStatRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.format_text())
    }
}

impl std::str::FromStr for AudioStatRecord {
    type Err = AudioErr;

    fn from_str(text: &str) -> Result<AudioStatRecord, AudioErr> {
        AudioStatRecord::parse_text(text)
    }
}

/// One kernel audio endpoint's telemetry, as `/dev/audiostat` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioStatRecord {
    /// `"R9AUSTAT"`.
    pub magic: [u8; 8],
    /// Protocol version, 1.
    pub version: u16,
    /// Frames per second, e.g. 48000.
    pub sample_rate: u32,
    /// 1 (mono), 2 (stereo) or 6 (5.1).
    pub channels: u8,
    /// 16 or 24 bit PCM.
    pub bit_depth: u8,
    /// Frames committed to the kernel DMA ring but not yet played.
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
            sample_rate: 48_000,
            channels: 2,
            bit_depth: 16,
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
        AudioStatRecord {
            sample_rate,
            channels,
            bit_depth,
            dac_ring_capacity: 0,
            ..AudioStatRecord::default()
        }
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

    /// The record's fields from a 64-byte wire image; the magic and the
    /// version are checked, the two closing pad bytes are not.
    pub fn from_bytes(bytes: &[u8; RECORD_LEN]) -> Result<AudioStatRecord, AudioErr> {
        if bytes[OFF_MAGIC..OFF_MAGIC + 8] != MAGIC {
            return Err(AudioErr::BadMagic);
        }
        let version =
            u16::from_le_bytes(bytes[OFF_VERSION..OFF_VERSION + 2].try_into().expect("two bytes"));
        if version != VERSION {
            return Err(AudioErr::BadVersion);
        }
        let mut reserved = [0u8; RESERVED_LEN];
        reserved.copy_from_slice(&bytes[OFF_RESERVED..OFF_RESERVED + RESERVED_LEN]);
        Ok(AudioStatRecord {
            magic: MAGIC,
            version,
            sample_rate: u32::from_le_bytes(
                bytes[OFF_SAMPLE_RATE..OFF_SAMPLE_RATE + 4].try_into().expect("four bytes"),
            ),
            channels: bytes[OFF_CHANNELS],
            bit_depth: bytes[OFF_BIT_DEPTH],
            dac_buffered_frames: u32::from_le_bytes(
                bytes[OFF_BUFFERED_FRAMES..OFF_BUFFERED_FRAMES + 4].try_into().expect("four bytes"),
            ),
            dac_ring_capacity: u32::from_le_bytes(
                bytes[OFF_RING_CAPACITY..OFF_RING_CAPACITY + 4].try_into().expect("four bytes"),
            ),
            dac_head_hw_ns: u64::from_le_bytes(
                bytes[OFF_HEAD_HW_NS..OFF_HEAD_HW_NS + 8].try_into().expect("eight bytes"),
            ),
            cumulative_underruns: u32::from_le_bytes(
                bytes[OFF_UNDERRUNS..OFF_UNDERRUNS + 4].try_into().expect("four bytes"),
            ),
            cumulative_overruns: u32::from_le_bytes(
                bytes[OFF_OVERRUNS..OFF_OVERRUNS + 4].try_into().expect("four bytes"),
            ),
            clock_drift_ppb: i32::from_le_bytes(
                bytes[OFF_DRIFT_PPB..OFF_DRIFT_PPB + 4].try_into().expect("four bytes"),
            ),
            _reserved: reserved,
        })
    }

    /// The record at the start of a byte slice, which must hold at least
    /// [`RECORD_LEN`] bytes. Bytes after the record are ignored.
    pub fn from_slice(bytes: &[u8]) -> Result<AudioStatRecord, AudioErr> {
        let head = bytes.get(..RECORD_LEN).ok_or(AudioErr::BadLength)?;
        let head: &[u8; RECORD_LEN] = head.try_into().map_err(|_| AudioErr::BadLength)?;
        AudioStatRecord::from_bytes(head)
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

    /// [`AudioStatRecord::format_text`], under the shorter name.
    pub fn to_text(&self) -> String {
        self.format_text()
    }

    /// Parse the text form. Every line is `key value`; `buffered_ms` is
    /// derived and accepted but not stored. The `format` line is required.
    pub fn parse_text(text: &str) -> Result<AudioStatRecord, AudioErr> {
        let mut record = AudioStatRecord::default();
        let mut seen_format = false;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (key, value) = line.split_once(char::is_whitespace).ok_or(AudioErr::BadText)?;
            let value = value.trim();
            match key {
                "format" => {
                    let mut parts = value.split('/');
                    let rate = parts.next().ok_or(AudioErr::BadText)?;
                    let channels = parts.next().ok_or(AudioErr::BadText)?;
                    let bits = parts.next().ok_or(AudioErr::BadText)?;
                    if parts.next().is_some() {
                        return Err(AudioErr::BadText);
                    }
                    record.sample_rate = rate.parse().map_err(|_| AudioErr::BadText)?;
                    record.channels = channels.parse().map_err(|_| AudioErr::BadText)?;
                    record.bit_depth = bits.parse().map_err(|_| AudioErr::BadText)?;
                    seen_format = true;
                }
                "buffered_frames" => {
                    record.dac_buffered_frames = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                "buffered_ms" => {
                    let _: f64 = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                "ring_capacity" => {
                    record.dac_ring_capacity = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                "hw_time_ns" => {
                    record.dac_head_hw_ns = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                "underruns" => {
                    record.cumulative_underruns = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                "overruns" => {
                    record.cumulative_overruns = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                "drift_ppb" => {
                    record.clock_drift_ppb = value.parse().map_err(|_| AudioErr::BadText)?;
                }
                _ => return Err(AudioErr::BadText),
            }
        }
        if seen_format { Ok(record) } else { Err(AudioErr::BadText) }
    }

    /// [`AudioStatRecord::parse_text`], under the shorter name.
    pub fn from_text(text: &str) -> Result<AudioStatRecord, AudioErr> {
        AudioStatRecord::parse_text(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AudioStatRecord {
        AudioStatRecord {
            magic: MAGIC,
            version: VERSION,
            sample_rate: 44_100,
            channels: 6,
            bit_depth: 24,
            dac_buffered_frames: 0x0102_0304,
            dac_ring_capacity: 0x0506_0708,
            dac_head_hw_ns: 0x090a_0b0c_0d0e_0f10,
            cumulative_underruns: 7,
            cumulative_overruns: 9,
            clock_drift_ppb: -40,
            _reserved: [0xaa; RESERVED_LEN],
        }
    }

    #[test]
    fn the_wire_is_sixty_four_bytes_at_the_specified_offsets() {
        let bytes = sample().to_bytes();
        assert_eq!(bytes.len(), RECORD_LEN);
        assert_eq!(bytes.len(), 64);
        assert_eq!(&bytes[OFF_MAGIC..OFF_MAGIC + 8], b"R9AUSTAT");
        assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(bytes[10..14].try_into().unwrap()), 44_100);
        assert_eq!(bytes[14], 6);
        assert_eq!(bytes[15], 24);
        assert_eq!(bytes[16..20], 0x0102_0304u32.to_le_bytes());
        assert_eq!(bytes[20..24], 0x0506_0708u32.to_le_bytes());
        assert_eq!(bytes[24..32], 0x090a_0b0c_0d0e_0f10u64.to_le_bytes());
        assert_eq!(bytes[32..36], 7u32.to_le_bytes());
        assert_eq!(bytes[36..40], 9u32.to_le_bytes());
        assert_eq!(i32::from_le_bytes(bytes[40..44].try_into().unwrap()), -40);
        assert_eq!(&bytes[44..62], &[0xaa; 18]);
        assert_eq!(&bytes[62..64], &[0, 0]);
    }

    #[test]
    fn every_field_round_trips() {
        let record = sample();
        let back = AudioStatRecord::from_bytes(&record.to_bytes()).unwrap();
        assert_eq!(back, record);
        assert_eq!(AudioStatRecord::from_slice(&record.to_bytes()).unwrap(), record);
    }

    #[test]
    fn bad_magic_and_version_are_refused() {
        let mut bytes = sample().to_bytes();
        bytes[0] = b'X';
        assert_eq!(AudioStatRecord::from_bytes(&bytes), Err(AudioErr::BadMagic));
        let mut bytes = sample().to_bytes();
        bytes[OFF_VERSION] = 2;
        assert_eq!(AudioStatRecord::from_bytes(&bytes), Err(AudioErr::BadVersion));
        assert_eq!(AudioStatRecord::from_slice(&[0u8; 63]), Err(AudioErr::BadLength));
    }

    #[test]
    fn the_text_form_is_the_specifications() {
        let record = AudioStatRecord {
            sample_rate: 48_000,
            channels: 2,
            bit_depth: 16,
            dac_buffered_frames: 2400,
            dac_ring_capacity: 9600,
            dac_head_hw_ns: 1_732_261_234_567_890,
            cumulative_underruns: 0,
            cumulative_overruns: 0,
            clock_drift_ppb: 1420,
            ..AudioStatRecord::default()
        };
        let expected = "format 48000/2/16\n\
                        buffered_frames 2400\n\
                        buffered_ms 50.000\n\
                        ring_capacity 9600\n\
                        hw_time_ns 1732261234567890\n\
                        underruns 0\n\
                        overruns 0\n\
                        drift_ppb +1420\n";
        assert_eq!(record.format_text(), expected);
        assert_eq!(AudioStatRecord::parse_text(expected).unwrap(), record);
        assert_eq!(record.to_text(), expected);
        assert_eq!(AudioStatRecord::from_text(expected).unwrap(), record);
    }

    #[test]
    fn text_rejects_what_is_not_one() {
        assert_eq!(AudioStatRecord::parse_text(""), Err(AudioErr::BadText));
        assert_eq!(AudioStatRecord::parse_text("format 48000/2\n"), Err(AudioErr::BadText));
        assert_eq!(
            AudioStatRecord::parse_text("format 48000/2/16\nnonsense 1\n"),
            Err(AudioErr::BadText)
        );
        assert_eq!(AudioStatRecord::parse_text("drift_ppb 1\n"), Err(AudioErr::BadText));
    }
}
