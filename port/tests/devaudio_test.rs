//! Host pins for the `#A` audio core: `/dev/audio`, `/dev/audioctl` and
//! `/dev/audiostat`.
//!
//! The mock DMA backend makes every scheduling interval deterministic, so
//! the tests can pin the 64-byte record against the `audiomux` codec
//! byte-for-byte, then walk the ring through commit, drain, starvation and
//! overflow.

use port::Result;
use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devaudio::{
    AudioDevice, AudioDmaBackend, AudioSettings, BIT_DEPTHS, CHANNEL_COUNTS, DmaProgress,
    DmaWindow, MAGIC, RECORD_LEN, RESERVED_LEN, TAIL_LEN, VERSION,
};

#[path = "../../sys/src/libstd_r9/examples/audiomux/src/stat.rs"]
#[allow(dead_code, clippy::enum_variant_names, clippy::wrong_self_convention)]
mod reference;

#[derive(Default)]
struct MockAudioDma {
    demand_frames: u32,
    step_ns: u64,
    hw_time_ns: u64,
    drift_ppb: i32,
    capture_data: Vec<u8>,
    seen: Vec<u8>,
    windows: usize,
    services: usize,
}

impl AudioDmaBackend for MockAudioDma {
    fn service(
        &mut self,
        pcm: DmaWindow<'_>,
        format: port::devaudio::PcmFormat,
    ) -> Result<DmaProgress> {
        self.services += 1;
        let available_frames = pcm.frames(format);
        if !pcm.head.is_empty() || !pcm.tail.is_empty() {
            self.windows += 1;
        }
        self.seen.extend_from_slice(pcm.head);
        self.seen.extend_from_slice(pcm.tail);
        self.hw_time_ns = self.hw_time_ns.saturating_add(self.step_ns);
        let consumed = available_frames.min(self.demand_frames);
        Ok(DmaProgress {
            consumed_frames: consumed,
            starved_frames: self.demand_frames - consumed,
            hw_time_ns: self.hw_time_ns,
            drift_ppb: self.drift_ppb,
        })
    }

    fn capture(&mut self, buf: &mut [u8], _format: port::devaudio::PcmFormat) -> Result<u64> {
        let n = buf.len().min(self.capture_data.len());
        buf[..n].copy_from_slice(&self.capture_data[..n]);
        Ok(n as u64)
    }
}

fn device(ring_frames: u32) -> AudioDevice<MockAudioDma> {
    AudioDevice::with_settings(MockAudioDma::default(), AudioSettings::default(), ring_frames)
        .expect("default format")
}

fn open_file(dev: &mut AudioDevice<MockAudioDma>, name: &[u8], mode: u32) -> Chan {
    let root = dev.attach();
    let file = dev.walk(&root, name).expect("walk file");
    dev.open(&file, mode).expect("open file")
}

fn frame_bytes(dev: &AudioDevice<MockAudioDma>) -> usize {
    dev.format().frame_bytes()
}

fn pcm(dev: &AudioDevice<MockAudioDma>, frames: usize, fill: u8) -> Vec<u8> {
    vec![fill; frames * frame_bytes(dev)]
}

#[test]
fn the_audiostat_record_is_the_audiomux_wire_image() {
    let mut dev = device(9_600);
    dev.backend_mut().step_ns = 1_732_261_234_567_890;
    dev.backend_mut().drift_ppb = 1_420;
    let mut audio = open_file(&mut dev, b"audio", OWRITE);
    let data = pcm(&dev, 2_400, 0x5a);
    assert_eq!(dev.write(&mut audio, &data, 0).unwrap(), data.len() as u64);
    assert_eq!(dev.pump().unwrap().consumed_frames, 0);

    let bytes = dev.audiostat_bytes();
    assert_eq!(bytes.len(), RECORD_LEN);
    assert_eq!(bytes.len(), reference::RECORD_LEN);
    assert_eq!(RECORD_LEN, reference::RECORD_LEN);

    let expected = reference::AudioStatRecord {
        magic: reference::MAGIC,
        version: reference::VERSION,
        sample_rate: 48_000,
        channels: 2,
        bit_depth: 16,
        dac_buffered_frames: 2_400,
        dac_ring_capacity: 9_600,
        dac_head_hw_ns: 1_732_261_234_567_890,
        cumulative_underruns: 0,
        cumulative_overruns: 0,
        clock_drift_ppb: 1_420,
        _reserved: [0; reference::RESERVED_LEN],
    };
    assert_eq!(expected.to_bytes(), bytes);
    assert_eq!(reference::AudioStatRecord::from_bytes(&bytes).unwrap(), expected);

    assert_eq!(&bytes[reference::OFF_MAGIC..reference::OFF_MAGIC + 8], b"R9AUSTAT");
    assert_eq!(
        u16::from_le_bytes(
            bytes[reference::OFF_VERSION..reference::OFF_VERSION + 2].try_into().unwrap()
        ),
        reference::VERSION
    );
    assert_eq!(
        u32::from_le_bytes(
            bytes[reference::OFF_SAMPLE_RATE..reference::OFF_SAMPLE_RATE + 4].try_into().unwrap()
        ),
        48_000
    );
    assert_eq!(bytes[reference::OFF_CHANNELS], 2);
    assert_eq!(bytes[reference::OFF_BIT_DEPTH], 16);
    assert_eq!(
        u32::from_le_bytes(
            bytes[reference::OFF_BUFFERED_FRAMES..reference::OFF_BUFFERED_FRAMES + 4]
                .try_into()
                .unwrap()
        ),
        2_400
    );
    assert_eq!(
        u32::from_le_bytes(
            bytes[reference::OFF_RING_CAPACITY..reference::OFF_RING_CAPACITY + 4]
                .try_into()
                .unwrap()
        ),
        9_600
    );
    assert_eq!(
        u64::from_le_bytes(
            bytes[reference::OFF_HEAD_HW_NS..reference::OFF_HEAD_HW_NS + 8].try_into().unwrap()
        ),
        1_732_261_234_567_890
    );
    assert_eq!(
        u32::from_le_bytes(
            bytes[reference::OFF_UNDERRUNS..reference::OFF_UNDERRUNS + 4].try_into().unwrap()
        ),
        0
    );
    assert_eq!(
        u32::from_le_bytes(
            bytes[reference::OFF_OVERRUNS..reference::OFF_OVERRUNS + 4].try_into().unwrap()
        ),
        0
    );
    assert_eq!(
        i32::from_le_bytes(
            bytes[reference::OFF_DRIFT_PPB..reference::OFF_DRIFT_PPB + 4].try_into().unwrap()
        ),
        1_420
    );
    assert_eq!(
        &bytes[reference::OFF_RESERVED..reference::OFF_RESERVED + reference::RESERVED_LEN],
        &[0u8; RESERVED_LEN]
    );
    assert_eq!(&bytes[reference::OFF_TAIL..reference::OFF_TAIL + TAIL_LEN], &[0u8, 0]);
    assert_eq!(MAGIC, reference::MAGIC);
    assert_eq!(VERSION, reference::VERSION);

    let text = "format 48000/2/16\n\
                buffered_frames 2400\n\
                buffered_ms 50.000\n\
                ring_capacity 9600\n\
                hw_time_ns 1732261234567890\n\
                underruns 0\n\
                overruns 0\n\
                drift_ppb +1420\n";
    assert_eq!(dev.audiostat_text(), text);
    assert_eq!(reference::AudioStatRecord::parse_text(text).unwrap(), expected);
}

#[test]
fn the_audiostat_file_serves_the_record_and_the_text_view() {
    let mut dev = device(9_600);
    dev.backend_mut().step_ns = 1_732_261_234_567_890;
    dev.backend_mut().drift_ppb = 1_420;
    let mut audio = open_file(&mut dev, b"audio", OWRITE);
    let data = pcm(&dev, 2_400, 0x33);
    dev.write(&mut audio, &data, 0).unwrap();
    dev.pump().unwrap();

    let mut stat = open_file(&mut dev, b"audiostat", OREAD);
    let mut binary = [0u8; RECORD_LEN];
    assert_eq!(dev.read(&mut stat, &mut binary, 0).unwrap(), RECORD_LEN as u64);
    assert_eq!(binary, dev.audiostat_bytes());

    let mut head = [0u8; 8];
    assert_eq!(dev.read(&mut stat, &mut head, reference::OFF_HEAD_HW_NS as u64).unwrap(), 8);
    assert_eq!(head, 1_732_261_234_567_890u64.to_le_bytes());

    let mut past = [0u8; 8];
    assert_eq!(dev.read(&mut stat, &mut past, RECORD_LEN as u64).unwrap(), 0);

    dev.set_stat_text_mode(true);
    let text = dev.audiostat_text();
    let mut buf = vec![0u8; text.len()];
    assert_eq!(dev.read(&mut stat, &mut buf, 0).unwrap(), text.len() as u64);
    assert_eq!(String::from_utf8(buf).unwrap(), text);
    assert_eq!(reference::AudioStatRecord::from_text(&text).unwrap().dac_buffered_frames, 2_400);
}

#[test]
fn pcm_commit_then_dma_drain_updates_telemetry_and_starves() {
    let mut dev = device(8);
    let mut audio = open_file(&mut dev, b"audio", OWRITE);
    let data = pcm(&dev, 4, 0x11);
    assert_eq!(dev.write(&mut audio, &data, 0).unwrap(), data.len() as u64);
    assert_eq!(dev.buffered_frames(), 4);
    assert_eq!(dev.dac_head_hw_ns(), 0);
    assert_eq!(dev.cumulative_underruns(), 0);

    dev.backend_mut().demand_frames = 2;
    dev.backend_mut().step_ns = 1_000_000;
    dev.backend_mut().drift_ppb = 250;
    let progress = dev.pump().unwrap();
    assert_eq!(
        progress,
        DmaProgress {
            consumed_frames: 2,
            starved_frames: 0,
            hw_time_ns: 1_000_000,
            drift_ppb: 250,
        }
    );
    assert_eq!(dev.buffered_frames(), 2);
    assert_eq!(dev.dac_head_hw_ns(), 1_000_000);
    assert_eq!(dev.clock_drift_ppb(), 250);

    let progress = dev.pump().unwrap();
    assert_eq!(progress.consumed_frames, 2);
    assert_eq!(progress.starved_frames, 0);
    assert_eq!(dev.buffered_frames(), 0);
    assert_eq!(dev.dac_head_hw_ns(), 2_000_000);
    assert_eq!(dev.cumulative_underruns(), 0);

    dev.backend_mut().demand_frames = 1;
    let progress = dev.pump().unwrap();
    assert_eq!(progress.consumed_frames, 0);
    assert_eq!(progress.starved_frames, 1);
    assert_eq!(dev.buffered_frames(), 0);
    assert_eq!(dev.dac_head_hw_ns(), 3_000_000);
    assert_eq!(dev.cumulative_underruns(), 1);
    assert_eq!(dev.backend().services, 3);

    let record = dev.stat_record();
    assert_eq!(record.dac_buffered_frames, 0);
    assert_eq!(record.dac_ring_capacity, 8);
    assert_eq!(record.dac_head_hw_ns, 3_000_000);
    assert_eq!(record.cumulative_underruns, 1);
    assert_eq!(record.clock_drift_ppb, 250);
}

#[test]
fn writes_past_the_ring_count_every_discarded_frame() {
    let mut dev = device(8);
    let mut audio = open_file(&mut dev, b"audio", OWRITE);

    let ten = pcm(&dev, 10, 0x22);
    assert_eq!(dev.write(&mut audio, &ten, 0).unwrap(), (8 * 4) as u64);
    assert_eq!(dev.buffered_frames(), 8);
    assert_eq!(dev.cumulative_overruns(), 2);

    let four = pcm(&dev, 4, 0x44);
    assert_eq!(dev.write(&mut audio, &four, 0).unwrap(), 0);
    assert_eq!(dev.buffered_frames(), 8);
    assert_eq!(dev.cumulative_overruns(), 6);
    assert_eq!(dev.stat_record().cumulative_overruns, 6);

    dev.backend_mut().demand_frames = 8;
    dev.backend_mut().step_ns = 500_000;
    dev.pump().unwrap();
    assert_eq!(dev.buffered_frames(), 0);
    assert_eq!(dev.cumulative_overruns(), 6);
    assert_eq!(dev.cumulative_underruns(), 0);
}

#[test]
fn the_dma_window_presents_committed_frames_in_order_across_the_wrap() {
    let mut dev = device(8);
    let mut audio = open_file(&mut dev, b"audio", OWRITE);

    let first: Vec<u8> = (0u8..24).collect();
    dev.write(&mut audio, &first, 0).unwrap();
    dev.backend_mut().demand_frames = 5;
    dev.pump().unwrap();
    assert_eq!(dev.buffered_frames(), 1);
    assert_eq!(dev.backend().seen, first);

    let second: Vec<u8> = (100u8..124).collect();
    dev.write(&mut audio, &second, 0).unwrap();
    assert_eq!(dev.buffered_frames(), 7);

    dev.backend_mut().demand_frames = 7;
    dev.backend_mut().seen.clear();
    dev.pump().unwrap();
    let mut expected = Vec::new();
    expected.extend_from_slice(&first[20..]);
    expected.extend_from_slice(&second);
    assert_eq!(dev.backend().seen, expected);
    assert_eq!(dev.backend().windows, 2);
    assert_eq!(dev.buffered_frames(), 0);
}

#[test]
fn pcm_writes_must_be_whole_frames() {
    let mut dev = device(8);
    let mut audio = open_file(&mut dev, b"audio", OWRITE);

    assert!(dev.write(&mut audio, &[0u8; 3], 0).is_err());
    assert_eq!(dev.buffered_frames(), 0);
    assert_eq!(dev.cumulative_overruns(), 0);

    assert_eq!(dev.write(&mut audio, &[0u8; 8], 0).unwrap(), 8);
    assert_eq!(dev.buffered_frames(), 2);

    let mut ctl = open_file(&mut dev, b"audioctl", OWRITE);
    dev.write(&mut ctl, b"bits 24\n", 0).unwrap();
    assert_eq!(dev.format().frame_bytes(), 6);
    assert_eq!(dev.buffered_frames(), 0);
    assert!(dev.write(&mut audio, &[0u8; 4], 0).is_err());
    assert_eq!(dev.write(&mut audio, &[0u8; 6], 0).unwrap(), 6);
    assert_eq!(dev.buffered_frames(), 1);
}

#[test]
fn audioctl_accepts_valid_settings_and_refuses_invalid_ones() {
    let mut dev = device(8);
    let mut ctl = open_file(&mut dev, b"audioctl", ORDWR);

    let valid = b"speed 48000\nchannels 2\nbits 24\nvolume 80 80\n";
    assert_eq!(dev.write(&mut ctl, valid, 0).unwrap(), valid.len() as u64);
    assert_eq!(
        dev.settings(),
        AudioSettings {
            format: port::devaudio::PcmFormat::new(48_000, 2, 24).unwrap(),
            volume_left: 80,
            volume_right: 80,
            muted: false,
        }
    );
    let mut text = [0u8; 128];
    let n = dev.read(&mut ctl, &mut text, 0).unwrap() as usize;
    assert_eq!(
        String::from_utf8_lossy(&text[..n]),
        "speed 48000\nchannels 2\nbits 24\nvolume 80 80\nmute 0\n"
    );

    let before = dev.settings();
    for bad in [
        "bits 7\n",
        "bits 0\n",
        "channels 0\n",
        "channels 3\n",
        "speed 0\n",
        "speed 7_999\n",
        "speed 192_001\n",
        "volume 101\n",
        "volume 80 101\n",
        "volume 80 80 80\n",
        "mute 2\n",
        "mute\n",
        "nonsense 1\n",
        "speed 44100\nbits 7\n",
    ] {
        assert!(dev.write(&mut ctl, bad.as_bytes(), 0).is_err(), "{bad:?} was accepted");
        assert_eq!(dev.settings(), before, "{bad:?} changed the settings");
    }

    dev.write(&mut ctl, b"volume 50\n", 0).unwrap();
    assert_eq!(dev.settings().volume_left, 50);
    assert_eq!(dev.settings().volume_right, 50);
    dev.write(&mut ctl, b"volume 30 70\nmute 1\n", 0).unwrap();
    assert_eq!(dev.settings().volume_left, 30);
    assert_eq!(dev.settings().volume_right, 70);
    assert!(dev.settings().muted);

    for channels in CHANNEL_COUNTS {
        let verb = format!("channels {channels}\n");
        dev.write(&mut ctl, verb.as_bytes(), 0).unwrap();
        assert_eq!(dev.format().channels, channels);
    }
    for bits in BIT_DEPTHS {
        let verb = format!("bits {bits}\n");
        dev.write(&mut ctl, verb.as_bytes(), 0).unwrap();
        assert_eq!(dev.format().bit_depth, bits);
    }

    dev.write(&mut ctl, b"reset\n", 0).unwrap();
    assert_eq!(dev.settings(), AudioSettings::default());
    assert_eq!(dev.audiocontrol_text(), "speed 48000\nchannels 2\nbits 16\nvolume 80 80\nmute 0\n");
}

#[test]
fn reset_flushes_the_ring_but_keeps_cumulative_telemetry() {
    let mut dev = device(8);
    let mut audio = open_file(&mut dev, b"audio", OWRITE);
    let mut ctl = open_file(&mut dev, b"audioctl", OWRITE);

    let data = pcm(&dev, 6, 0x77);
    dev.write(&mut audio, &data, 0).unwrap();
    dev.backend_mut().demand_frames = 1;
    dev.backend_mut().step_ns = 10;
    dev.pump().unwrap();
    let head = dev.dac_head_hw_ns();

    dev.write(&mut ctl, b"reset\n", 0).unwrap();
    assert_eq!(dev.buffered_frames(), 0);
    assert_eq!(dev.dac_head_hw_ns(), head);
    assert_eq!(dev.format(), port::devaudio::PcmFormat::default());
}

#[test]
fn the_tree_exposes_three_files_and_optional_capture() {
    let mut dev = device(8);
    let root = dev.attach();
    assert_eq!(root.path, b"#A");

    let audio = dev.walk(&root, b"audio").unwrap();
    assert_eq!(audio.qid.typ, 0);
    assert!(dev.walk(&root, b"speaker").is_err());
    assert!(dev.walk(&root, b"audio/ctl").is_err());
    assert!(dev.open(&audio, OREAD).is_err());
    assert!(dev.open(&audio, OWRITE).is_ok());

    dev.set_capture_enabled(true);
    dev.backend_mut().capture_data = vec![0x11, 0x22, 0x33, 0x44];
    let mut capture = open_file(&mut dev, b"audio", OREAD);
    let mut buf = [0u8; 4];
    assert_eq!(dev.read(&mut capture, &mut buf, 0).unwrap(), 4);
    assert_eq!(buf, [0x11, 0x22, 0x33, 0x44]);

    let stat = dev.walk(&root, b"audiostat").unwrap();
    assert!(dev.open(&stat, OWRITE).is_err());
    let ctl = dev.walk(&root, b"audioctl").unwrap();
    assert!(dev.open(&ctl, OWRITE).is_ok());
}

#[test]
fn a_late_lower_hardware_timestamp_never_moves_the_head_backwards() {
    let mut dev = device(8);
    let mut audio = open_file(&mut dev, b"audio", OWRITE);
    let data = pcm(&dev, 2, 0);
    dev.write(&mut audio, &data, 0).unwrap();

    dev.backend_mut().demand_frames = 1;
    dev.backend_mut().step_ns = 1_000;
    dev.pump().unwrap();
    assert_eq!(dev.dac_head_hw_ns(), 1_000);

    dev.backend_mut().hw_time_ns = 500;
    dev.backend_mut().step_ns = 0;
    dev.pump().unwrap();
    assert_eq!(dev.dac_head_hw_ns(), 1_000);
    assert_eq!(dev.buffered_frames(), 0);
}
