//! The fixed-capacity PCM ring and the saturating multi-client mixer.

use audiomux::mixer::Mixer;
use audiomux::ring::{
    MAX_SAMPLE, MIN_SAMPLE, PcmFormat, PcmRing, PushOutcome, decode_sample, encode_sample,
};
use audiomux::stat::AudioErr;

fn format(channels: u8, bit_depth: u8) -> PcmFormat {
    PcmFormat::new(48_000, channels, bit_depth).unwrap()
}

#[test]
fn sixteen_bit_stereo_frames_round_trip_byte_for_byte() {
    let format = format(2, 16);
    let mut ring = PcmRing::new(format, 8).unwrap();
    let frames: [[i16; 2]; 4] = [[100, -100], [i16::MAX, i16::MIN], [0, 1], [-2, 3]];
    let mut bytes = Vec::new();
    for frame in frames {
        for sample in frame {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
    }
    assert_eq!(ring.push_bytes(&bytes), bytes.len());
    assert_eq!(ring.available(), 4);
    let mut out = vec![0u8; bytes.len()];
    assert_eq!(ring.pop_bytes(&mut out), bytes.len());
    assert_eq!(out, bytes);
    assert!(ring.is_empty());
}

#[test]
fn twenty_four_bit_six_channel_frames_round_trip() {
    let format = format(6, 24);
    let mut ring = PcmRing::new(format, 4).unwrap();
    let values = [MIN_SAMPLE, -1, 0, 1, MAX_SAMPLE, 0x12_3456, -0x12_3456, 42, 7, 8, 9, 10];
    let mut bytes = Vec::new();
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes()[..3]);
    }
    assert_eq!(bytes.len(), format.frame_bytes() * 2);
    ring.push_bytes(&bytes);
    let mut out = vec![0u8; bytes.len()];
    ring.pop_bytes(&mut out);
    assert_eq!(out, bytes);
}

#[test]
fn the_wire_scale_is_twenty_four_bit_for_every_depth() {
    let sixteen = format(1, 16);
    let twenty_four = format(1, 24);
    let max = [0xff, 0x7f];
    let min = [0x00, 0x80];
    assert_eq!(decode_sample(sixteen, &max), i16::MAX as i32 * 256);
    assert_eq!(decode_sample(sixteen, &min), i16::MIN as i32 * 256);
    let mut out = [0u8; 2];
    encode_sample(sixteen, MAX_SAMPLE, &mut out);
    assert_eq!(out, max);
    encode_sample(sixteen, MIN_SAMPLE, &mut out);
    assert_eq!(out, min);
    let mut out24 = [0u8; 3];
    encode_sample(twenty_four, MAX_SAMPLE, &mut out24);
    assert_eq!(out24, [0xff, 0xff, 0x7f]);
    assert_eq!(decode_sample(twenty_four, &out24), MAX_SAMPLE);
}

#[test]
fn a_full_ring_counts_what_it_discards() {
    let mut ring = PcmRing::new(format(1, 16), 2).unwrap();
    assert_eq!(ring.push_frame(&[1]), PushOutcome::Pushed);
    assert_eq!(ring.push_frame(&[2]), PushOutcome::Pushed);
    assert_eq!(ring.push_frame(&[3]), PushOutcome::Overrun);
    assert_eq!(ring.overruns(), 1);
    assert_eq!(ring.available(), 2);
    assert_eq!(ring.free(), 0);
    let mut frame = [0i32; 1];
    assert!(ring.pop_frame(&mut frame));
    assert_eq!(frame, [1]);
    assert!(ring.pop_frame(&mut frame));
    assert_eq!(frame, [2]);
}

#[test]
fn starvation_is_silence_and_one_event_per_run() {
    let mut ring = PcmRing::new(format(2, 16), 4).unwrap();
    let mut frame = [7i32; 2];
    assert!(!ring.pop_frame(&mut frame));
    assert_eq!(frame, [0, 0]);
    assert!(!ring.pop_frame(&mut frame));
    assert_eq!(ring.underruns(), 1);
    assert_eq!(ring.underrun_frames(), 2);
    ring.push_frame(&[100, 100]);
    assert!(ring.pop_frame(&mut frame));
    assert_eq!(ring.underruns(), 1);
    assert!(!ring.pop_frame(&mut frame));
    assert_eq!(ring.underruns(), 2);
}

#[test]
fn formats_the_device_cannot_play_are_refused() {
    assert_eq!(PcmFormat::new(0, 2, 16).unwrap_err(), AudioErr::BadRate);
    assert_eq!(PcmFormat::new(48_000, 3, 16).unwrap_err(), AudioErr::BadChannels);
    assert_eq!(PcmFormat::new(48_000, 2, 20).unwrap_err(), AudioErr::BadBitDepth);
    assert_eq!(PcmRing::new(format(2, 16), 0).unwrap_err(), AudioErr::BadCapacity);
    assert_eq!(format(2, 16).frame_bytes(), 4);
    assert_eq!(format(6, 24).frame_bytes(), 18);
    assert_eq!(format(1, 16).tag(), "48000/1/16");
}

#[test]
fn two_clients_sum_and_saturate() {
    let format = format(1, 16);
    let mut mixer = Mixer::new(format);
    assert!(mixer.add_stream(1, 4));
    assert!(mixer.add_stream(2, 4));
    assert!(!mixer.add_stream(1, 4));
    assert_eq!(mixer.stream_count(), 2);

    mixer.write(1, &5_000i16.to_le_bytes());
    mixer.write(2, &7_000i16.to_le_bytes());
    let mut out = [0i32; 1];
    assert_eq!(mixer.mix_into(1, &mut out), 1);
    assert_eq!(out[0], 12_000 * 256);

    for id in [1, 2] {
        mixer.write(id, &i16::MAX.to_le_bytes());
        mixer.write(id, &i16::MAX.to_le_bytes());
    }
    let mut out = [0i32; 2];
    mixer.mix_into(2, &mut out);
    assert_eq!(out, [MAX_SAMPLE, MAX_SAMPLE]);

    for id in [1, 2] {
        mixer.write(id, &i16::MIN.to_le_bytes());
    }
    let mut out = [0i32; 1];
    mixer.mix_into(1, &mut out);
    assert_eq!(out, [MIN_SAMPLE]);
}

#[test]
fn volume_mute_and_removal_act_per_stream() {
    let format = format(1, 16);
    let mut mixer = Mixer::new(format);
    mixer.add_stream(1, 4);
    mixer.add_stream(2, 4);
    mixer.write(1, &1_000i16.to_le_bytes());
    mixer.write(2, &1_000i16.to_le_bytes());
    assert!(mixer.set_volume(1, 50));
    assert_eq!(mixer.volume(1), Some(50));
    assert!(mixer.set_muted(2, true));
    assert_eq!(mixer.muted(2), Some(true));

    let mut out = [0i32; 1];
    mixer.mix_into(1, &mut out);
    assert_eq!(out[0], 500 * 256);

    assert!(mixer.remove_stream(2));
    assert!(!mixer.remove_stream(2));
    assert_eq!(mixer.write(2, &[0, 0]), 0);
    assert_eq!(mixer.stream_ids(), vec![1]);
}
