//! The 64-byte `/dev/audiostat` wire format and its text form.

use audiomux::stat::{
    AudioErr, AudioStatRecord, MAGIC, OFF_BIT_DEPTH, OFF_BUFFERED_FRAMES, OFF_CHANNELS,
    OFF_DRIFT_PPB, OFF_HEAD_HW_NS, OFF_MAGIC, OFF_OVERRUNS, OFF_RESERVED, OFF_RING_CAPACITY,
    OFF_SAMPLE_RATE, OFF_TAIL, OFF_UNDERRUNS, OFF_VERSION, RECORD_LEN, RESERVED_LEN, TAIL_LEN,
    VERSION,
};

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
        cumulative_underruns: 3,
        cumulative_overruns: 5,
        clock_drift_ppb: -40,
        _reserved: [0; RESERVED_LEN],
    }
}

#[test]
fn the_record_is_sixty_four_bytes_at_the_documented_offsets() {
    let bytes = sample().to_bytes();
    assert_eq!(bytes.len(), 64);
    assert_eq!(RECORD_LEN, 64);
    assert_eq!((OFF_MAGIC, OFF_VERSION, OFF_SAMPLE_RATE), (0, 8, 10));
    assert_eq!((OFF_CHANNELS, OFF_BIT_DEPTH), (14, 15));
    assert_eq!((OFF_BUFFERED_FRAMES, OFF_RING_CAPACITY), (16, 20));
    assert_eq!(OFF_HEAD_HW_NS, 24);
    assert_eq!((OFF_UNDERRUNS, OFF_OVERRUNS), (32, 36));
    assert_eq!(OFF_DRIFT_PPB, 40);
    assert_eq!((OFF_RESERVED, OFF_TAIL), (44, 62));
    assert_eq!((RESERVED_LEN, TAIL_LEN), (18, 2));

    assert_eq!(&bytes[0..8], b"R9AUSTAT");
    assert_eq!(u16::from_le_bytes(bytes[8..10].try_into().unwrap()), 1);
    assert_eq!(u32::from_le_bytes(bytes[10..14].try_into().unwrap()), 44_100);
    assert_eq!(bytes[14], 6);
    assert_eq!(bytes[15], 24);
    assert_eq!(bytes[16..20], 0x0102_0304u32.to_le_bytes());
    assert_eq!(bytes[20..24], 0x0506_0708u32.to_le_bytes());
    assert_eq!(bytes[24..32], 0x090a_0b0c_0d0e_0f10u64.to_le_bytes());
    assert_eq!(bytes[32..36], 3u32.to_le_bytes());
    assert_eq!(bytes[36..40], 5u32.to_le_bytes());
    assert_eq!(i32::from_le_bytes(bytes[40..44].try_into().unwrap()), -40);
    assert_eq!(&bytes[44..64], &[0u8; 20]);
}

#[test]
fn every_field_round_trips_through_the_wire() {
    let record = sample();
    let bytes = record.to_bytes();
    assert_eq!(AudioStatRecord::from_bytes(&bytes).unwrap(), record);
    assert_eq!(AudioStatRecord::from_slice(&bytes).unwrap(), record);
    assert_eq!(bytes, AudioStatRecord::from_bytes(&bytes).unwrap().to_bytes());
}

#[test]
fn bad_magic_version_and_short_slices_are_refused() {
    let mut bytes = sample().to_bytes();
    bytes[0] = b'X';
    assert_eq!(AudioStatRecord::from_bytes(&bytes).unwrap_err(), AudioErr::BadMagic);

    let mut bytes = sample().to_bytes();
    bytes[OFF_VERSION] = 2;
    assert_eq!(AudioStatRecord::from_bytes(&bytes).unwrap_err(), AudioErr::BadVersion);

    assert_eq!(AudioStatRecord::from_slice(&[0u8; 63]).unwrap_err(), AudioErr::BadLength);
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
    assert_eq!(record.to_text(), expected);
    assert_eq!(AudioStatRecord::parse_text(expected).unwrap(), record);
    assert_eq!(AudioStatRecord::from_text(expected).unwrap(), record);
}

#[test]
fn text_refuses_what_is_not_a_whole_status() {
    assert_eq!(AudioStatRecord::parse_text("").unwrap_err(), AudioErr::BadText);
    assert_eq!(AudioStatRecord::parse_text("format 48000/2\n").unwrap_err(), AudioErr::BadText);
    assert_eq!(
        AudioStatRecord::parse_text("format 48000/2/16\nbogus 1\n").unwrap_err(),
        AudioErr::BadText
    );
    assert_eq!(AudioStatRecord::parse_text("drift_ppb 1\n").unwrap_err(), AudioErr::BadText);
}

#[test]
fn buffered_duration_follows_the_frames_and_rate() {
    let mut record = AudioStatRecord::new(48_000, 2, 16);
    record.dac_buffered_frames = 2400;
    assert_eq!(record.buffered_ns(), 50_000_000);
    record.sample_rate = 0;
    assert_eq!(record.buffered_ns(), 0);
}
