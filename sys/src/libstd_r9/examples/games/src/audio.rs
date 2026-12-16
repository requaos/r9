//! MPEG audio framing, the `/dev/audio` PCM bridge, and the jukebox
//! library model behind Harvey's `mp3dec`, `mp3enc` and `music/jukebox`.
//!
//! The decoder half parses MPEG-1/2/2.5 Layer I–III frame headers, walks
//! the frames of a stream (skipping ID3v2 tags), and hands each frame to
//! `nanomp3` for real PCM synthesis.  Frames the decoder cannot use are
//! still accounted for at their true duration, so a sink observes the
//! stream's timing even while the decoder resynchronises.  Silent frames
//! stand in for jukefs placeholder tracks; there is no encoder.

use std::io::{self, Write};

use nanomp3::{Decoder, MAX_SAMPLES_PER_FRAME};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Version {
    Mpeg1,
    Mpeg2,
    Mpeg25,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Mp3Header {
    pub version: Version,
    pub layer: u8,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub padding: bool,
    pub channels: u8,
    pub frame_len: usize,
    pub samples: u32,
}

const BITRATES_V1_L1: [u32; 15] =
    [0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448];
const BITRATES_V1_L2: [u32; 15] =
    [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
const BITRATES_V1_L3: [u32; 15] =
    [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
const BITRATES_V2_L1: [u32; 15] =
    [0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256];
const BITRATES_V2_L23: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

const RATES_V1: [u32; 3] = [44100, 48000, 32000];
const RATES_V2: [u32; 3] = [22050, 24000, 16000];
const RATES_V25: [u32; 3] = [11025, 12000, 8000];

impl Mp3Header {
    pub fn parse(bytes: &[u8]) -> Option<Mp3Header> {
        if bytes.len() < 4 {
            return None;
        }
        let header = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if header >> 21 != 0x7FF {
            return None;
        }
        let version = match (header >> 19) & 0b11 {
            0b00 => Version::Mpeg25,
            0b10 => Version::Mpeg2,
            0b11 => Version::Mpeg1,
            _ => return None,
        };
        let layer_bits = (header >> 17) & 0b11;
        let layer = match layer_bits {
            0b11 => 1,
            0b10 => 2,
            0b01 => 3,
            _ => return None,
        };
        let bitrate_index = ((header >> 12) & 0xF) as usize;
        let rate_index = ((header >> 10) & 0b11) as usize;
        if bitrate_index == 0 || bitrate_index == 15 || rate_index == 3 {
            return None;
        }
        let bitrate_kbps = match (version, layer) {
            (Version::Mpeg1, 1) => BITRATES_V1_L1[bitrate_index],
            (Version::Mpeg1, 2) => BITRATES_V1_L2[bitrate_index],
            (Version::Mpeg1, 3) => BITRATES_V1_L3[bitrate_index],
            (_, 1) => BITRATES_V2_L1[bitrate_index],
            _ => BITRATES_V2_L23[bitrate_index],
        };
        let sample_rate = match version {
            Version::Mpeg1 => RATES_V1[rate_index],
            Version::Mpeg2 => RATES_V2[rate_index],
            Version::Mpeg25 => RATES_V25[rate_index],
        };
        let padding = (header >> 9) & 1 == 1;
        let channels = if (header >> 6) & 0b11 == 0b11 { 1 } else { 2 };
        let frame_len = if layer == 1 {
            ((12 * bitrate_kbps * 1000 / sample_rate) as usize + usize::from(padding)) * 4
        } else {
            let coefficient = if version == Version::Mpeg1 || layer == 3 { 144 } else { 72 };
            (coefficient * bitrate_kbps * 1000 / sample_rate) as usize + usize::from(padding)
        };
        let samples = match layer {
            1 => 384,
            2 => 1152,
            _ => {
                if version == Version::Mpeg1 {
                    1152
                } else {
                    576
                }
            }
        };
        Some(Mp3Header {
            version,
            layer,
            bitrate_kbps,
            sample_rate,
            padding,
            channels,
            frame_len,
            samples,
        })
    }

    pub fn pcm_bytes(&self) -> usize {
        self.samples as usize * self.channels as usize * 2
    }

    /// Milliseconds of audio one frame carries.
    pub fn duration_ms(&self) -> u32 {
        (self.samples as u64 * 1000 / self.sample_rate as u64) as u32
    }
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct StreamInfo {
    pub frames: u32,
    pub sample_rate: u32,
    pub channels: u8,
    pub samples: u64,
    pub bytes: u64,
}

/// Skip an ID3v2 tag if one begins the buffer.
pub fn skip_id3(data: &[u8]) -> usize {
    if data.len() >= 10 && &data[..3] == b"ID3" {
        let size = ((data[6] as usize & 0x7F) << 21)
            | ((data[7] as usize & 0x7F) << 14)
            | ((data[8] as usize & 0x7F) << 7)
            | (data[9] as usize & 0x7F);
        let footer = if data[5] & 0x10 != 0 { 10 } else { 0 };
        (10 + size + footer).min(data.len())
    } else {
        0
    }
}

/// Every frame header in a stream, with its offset.
pub fn frames(data: &[u8]) -> Vec<(usize, Mp3Header)> {
    let mut out = Vec::new();
    let mut offset = skip_id3(data);
    while offset + 4 <= data.len() {
        let Some(header) = Mp3Header::parse(&data[offset..]) else {
            if data[offset..].starts_with(b"TAG") || data[offset..].starts_with(b"APETAG") {
                break;
            }
            offset += 1;
            continue;
        };
        if header.frame_len < 4 || offset + header.frame_len > data.len() {
            break;
        }
        out.push((offset, header));
        offset += header.frame_len;
    }
    out
}

pub trait PcmSink {
    fn write_pcm(&mut self, pcm: &[u8]) -> io::Result<()>;
}

impl PcmSink for Vec<u8> {
    fn write_pcm(&mut self, pcm: &[u8]) -> io::Result<()> {
        self.extend_from_slice(pcm);
        Ok(())
    }
}

/// `/dev/audio` after `/dev/audioctl` has been told the format.
pub struct AudioDevice {
    audio: std::fs::File,
}

impl AudioDevice {
    pub fn open(sample_rate: u32, channels: u8) -> io::Result<Self> {
        use std::fs::OpenOptions;
        if let Ok(mut ctl) = OpenOptions::new().write(true).open("/dev/audioctl") {
            let _ = writeln!(ctl, "rate {sample_rate}");
            let _ = writeln!(ctl, "chans {channels}");
            let _ = writeln!(ctl, "fmt s16le");
        }
        let audio = OpenOptions::new().write(true).open("/dev/audio")?;
        Ok(Self { audio })
    }
}

impl PcmSink for AudioDevice {
    fn write_pcm(&mut self, pcm: &[u8]) -> io::Result<()> {
        self.audio.write_all(pcm)
    }
}

/// Walk the stream, decoding every frame to signed 16-bit little-endian
/// PCM.  A frame the decoder rejects still costs its header's duration of
/// silence, so resynchronisation never shifts the stream's timing.
pub fn decode_to_pcm<S: PcmSink>(data: &[u8], sink: &mut S) -> io::Result<StreamInfo> {
    let mut info = StreamInfo::default();
    let mut rest = &data[skip_id3(data)..];
    let mut decoder = Decoder::new();
    let mut pcm = [0i16; MAX_SAMPLES_PER_FRAME];
    let mut bytes = Vec::with_capacity(MAX_SAMPLES_PER_FRAME * 2);
    while !rest.is_empty() {
        let header = Mp3Header::parse(rest);
        let (consumed, result) = decoder.decode(rest, &mut pcm);
        if consumed == 0 {
            break;
        }
        rest = &rest[consumed..];
        match result {
            Ok(frame) => {
                let channels = frame.channels.num() as usize;
                if info.frames == 0 {
                    info.sample_rate = frame.sample_rate;
                    info.channels = channels as u8;
                }
                let samples = frame.samples_produced * channels;
                write_samples(sink, &pcm[..samples], &mut bytes)?;
                info.frames += 1;
                info.samples += frame.samples_produced as u64;
                info.bytes += (samples * 2) as u64;
            }
            Err(_) => {
                let Some(header) = header else { continue };
                if info.frames == 0 {
                    info.sample_rate = header.sample_rate;
                    info.channels = header.channels;
                }
                let silent = header.pcm_bytes();
                bytes.clear();
                bytes.resize(silent, 0);
                sink.write_pcm(&bytes)?;
                info.frames += 1;
                info.samples += header.samples as u64;
                info.bytes += silent as u64;
            }
        }
    }
    Ok(info)
}

/// The rate `/dev/audio` starts at; Harvey's mp3dec announces any other.
pub const AUDIO_RATE: u32 = 44100;

/// Harvey `mp3dec`'s `output`: every frame as 16-bit little-endian stereo
/// (mono duplicated into both channels), with `on_rate` told whenever the
/// stream's sample rate differs from the one in force.
pub fn decode_stereo<S: PcmSink>(
    data: &[u8],
    sink: &mut S,
    mut on_rate: impl FnMut(u32),
) -> io::Result<StreamInfo> {
    let mut info = StreamInfo::default();
    let mut rate = AUDIO_RATE;
    let mut rest = &data[skip_id3(data)..];
    let mut decoder = Decoder::new();
    let mut pcm = [0i16; MAX_SAMPLES_PER_FRAME];
    let mut bytes = Vec::with_capacity(MAX_SAMPLES_PER_FRAME * 4);
    while !rest.is_empty() {
        let header = Mp3Header::parse(rest);
        let (consumed, result) = decoder.decode(rest, &mut pcm);
        if consumed == 0 {
            break;
        }
        rest = &rest[consumed..];
        let (frame_rate, channels, samples) = match result {
            Ok(frame) => (frame.sample_rate, frame.channels.num() as usize, frame.samples_produced),
            Err(_) => {
                let Some(header) = header else { continue };
                pcm[..header.samples as usize * 2].fill(0);
                (header.sample_rate, 2, header.samples as usize)
            }
        };
        if frame_rate != rate {
            rate = frame_rate;
            on_rate(rate);
        }
        if info.frames == 0 {
            info.sample_rate = frame_rate;
            info.channels = 2;
        }
        stereo_bytes(&pcm, channels, samples, &mut bytes);
        sink.write_pcm(&bytes)?;
        info.frames += 1;
        info.samples += samples as u64;
        info.bytes += bytes.len() as u64;
    }
    Ok(info)
}

/// `samples` frames of `channels`-interleaved PCM as little-endian stereo
/// bytes; mono is "stereoized" into both channels.
pub fn stereo_bytes(pcm: &[i16], channels: usize, samples: usize, bytes: &mut Vec<u8>) {
    bytes.clear();
    for i in 0..samples {
        let (l, r) = if channels == 1 { (pcm[i], pcm[i]) } else { (pcm[2 * i], pcm[2 * i + 1]) };
        bytes.extend_from_slice(&l.to_le_bytes());
        bytes.extend_from_slice(&r.to_le_bytes());
    }
}

/// `mp3enc` needs a real MPEG Layer III encoder (Harvey's is LAME); r9 has
/// none, so it refuses rather than writing silence.
pub const MP3ENC_UNAVAILABLE: &str =
    "no MPEG audio encoder: Harvey's mp3enc is a LAME port that r9 does not have";

fn write_samples<S: PcmSink>(sink: &mut S, samples: &[i16], bytes: &mut Vec<u8>) -> io::Result<()> {
    bytes.clear();
    bytes.reserve(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    sink.write_pcm(bytes)
}

/// Total play time of the frames in a stream.
pub fn duration_ms(data: &[u8]) -> u32 {
    frames(data).iter().map(|(_, header)| header.duration_ms()).sum()
}

/// Build one silent MPEG-1 Layer III frame at 128 kbps, 44.1 kHz.
pub fn silent_frame() -> Vec<u8> {
    let header = Mp3Header::parse(&[0xFF, 0xFB, 0x90, 0x00]).expect("constant header");
    let mut frame = vec![0u8; header.frame_len];
    frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
    frame
}

/// A short silent frame sequence standing in for a library track.
pub fn encode_silence_placeholder(seconds: u32) -> Vec<u8> {
    encode_silence(seconds.clamp(1, 2) * 1000)
}

/// Encode `milliseconds` of silence as MPEG-1 Layer III frames.
pub fn encode_silence(milliseconds: u32) -> Vec<u8> {
    let frame_ms = 26;
    let count = milliseconds.div_ceil(frame_ms).max(1);
    let mut out = Vec::with_capacity(count as usize * 417);
    for _ in 0..count {
        out.extend_from_slice(&silent_frame());
    }
    out
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub data_bytes: u32,
}

pub fn parse_wav(data: &[u8]) -> Result<WavInfo, String> {
    if data.len() < 12 || &data[..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut offset = 12;
    let mut info = WavInfo { sample_rate: 0, channels: 0, bits: 0, data_bytes: 0 };
    while offset + 8 <= data.len() {
        let id = &data[offset..offset + 4];
        let size = u32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let body = offset + 8;
        if id == b"fmt " && body + 16 <= data.len() {
            info.channels = u16::from_le_bytes(data[body + 2..body + 4].try_into().unwrap());
            info.sample_rate = u32::from_le_bytes(data[body + 4..body + 8].try_into().unwrap());
            info.bits = u16::from_le_bytes(data[body + 14..body + 16].try_into().unwrap());
        } else if id == b"data" {
            info.data_bytes = size.min(data.len().saturating_sub(body)) as u32;
            break;
        }
        offset = body + size + (size & 1);
    }
    if info.sample_rate == 0 || info.channels == 0 {
        return Err("WAVE has no fmt chunk".into());
    }
    Ok(info)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Track {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub seconds: u32,
}

impl Track {
    pub fn parse(line: &str) -> Option<Track> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        let path = fields[0].trim();
        if path.is_empty() {
            return None;
        }
        let title =
            fields.get(1).map(|s| s.trim()).filter(|s| !s.is_empty()).unwrap_or_else(|| {
                path.rsplit('/').next().unwrap_or(path).trim_end_matches(".mp3")
            });
        let artist = fields.get(2).map(|s| s.trim()).unwrap_or("").to_string();
        let album = fields.get(3).map(|s| s.trim()).unwrap_or("").to_string();
        let seconds = fields.get(4).and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        Some(Track { path: path.to_string(), title: title.to_string(), artist, album, seconds })
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Playlist {
    pub tracks: Vec<Track>,
}

impl Playlist {
    pub fn parse(text: &str) -> Self {
        let tracks = text.lines().filter_map(Track::parse).collect();
        Self { tracks }
    }

    pub fn total_seconds(&self) -> u32 {
        self.tracks.iter().map(|track| track.seconds).sum()
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PlayerState {
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Debug)]
pub struct Jukebox {
    pub playlist: Playlist,
    pub current: usize,
    pub state: PlayerState,
    pub repeat: bool,
    pub shuffle: bool,
}

impl Jukebox {
    pub fn new(playlist: Playlist) -> Self {
        Self { playlist, current: 0, state: PlayerState::Stopped, repeat: false, shuffle: false }
    }

    pub fn play(&mut self) {
        if !self.playlist.tracks.is_empty() {
            self.state = PlayerState::Playing;
        }
    }

    pub fn pause(&mut self) {
        if self.state == PlayerState::Playing {
            self.state = PlayerState::Paused;
        } else if self.state == PlayerState::Paused {
            self.state = PlayerState::Playing;
        }
    }

    pub fn stop(&mut self) {
        self.state = PlayerState::Stopped;
        self.current = 0;
    }

    pub fn current(&self) -> Option<&Track> {
        self.playlist.tracks.get(self.current)
    }

    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&Track> {
        if self.playlist.tracks.is_empty() {
            return None;
        }
        if self.current + 1 < self.playlist.tracks.len() {
            self.current += 1;
        } else if self.repeat {
            self.current = 0;
        } else {
            self.state = PlayerState::Stopped;
            return None;
        }
        self.current()
    }

    pub fn previous(&mut self) -> Option<&Track> {
        if self.playlist.tracks.is_empty() {
            return None;
        }
        if self.current > 0 {
            self.current -= 1;
        } else if self.repeat {
            self.current = self.playlist.tracks.len() - 1;
        }
        self.current()
    }

    pub fn select(&mut self, index: usize) -> bool {
        if index < self.playlist.tracks.len() {
            self.current = index;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Jukebox, Mp3Header, PcmSink, Playlist, Version, decode_to_pcm, duration_ms, encode_silence,
        frames, parse_wav, skip_id3,
    };

    fn frame_header(byte: u8) -> Vec<u8> {
        let mut frame = vec![byte; 417];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        frame
    }

    #[test]
    fn parses_a_mpeg1_layer3_header() {
        let header = Mp3Header::parse(&[0xFF, 0xFB, 0x90, 0x00]).unwrap();
        assert_eq!(header.version, Version::Mpeg1);
        assert_eq!(header.layer, 3);
        assert_eq!(header.bitrate_kbps, 128);
        assert_eq!(header.sample_rate, 44100);
        assert_eq!(header.channels, 2);
        assert_eq!(header.frame_len, 417);
        assert_eq!(header.samples, 1152);
        assert_eq!(header.duration_ms(), 26);
        assert_eq_pcm(&header);
        assert!(Mp3Header::parse(&[0, 0, 0, 0]).is_none());
        assert!(Mp3Header::parse(&[0xFF, 0xE0, 0x00, 0x00]).is_none());
    }

    fn assert_eq_pcm(header: &Mp3Header) {
        assert_eq!(header.pcm_bytes(), 4608);
    }

    #[test]
    fn walks_frames_and_skips_id3() {
        let mut data = b"ID3\x04\x00\x00\x00\x00\x00\x04abcd".to_vec();
        data.extend_from_slice(&frame_header(1));
        data.extend_from_slice(&frame_header(2));
        assert_eq!(skip_id3(&data), 14);
        let found = frames(&data);
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].0, 14);
        assert_eq!(found[1].0, 14 + 417);
        assert_eq!(duration_ms(&data), 52);
    }

    #[test]
    fn undecodable_frames_keep_their_timing() {
        let mut data = frame_header(0);
        data.extend_from_slice(&frame_header(0));
        let mut pcm = Vec::new();
        let info = decode_to_pcm(&data, &mut pcm).unwrap();
        assert_eq!(info.frames, 2);
        assert_eq!(info.bytes, 9216);
        assert_eq!(info.samples, 2304);
        assert_eq!(pcm.len(), 9216);
        assert!(pcm.iter().all(|byte| *byte == 0));
        let mut sink = Vec::new();
        sink.write_pcm(&[1, 2, 3]).unwrap();
        assert_eq!(sink, vec![1, 2, 3]);
    }

    #[test]
    fn decodes_real_layer_two_pcm() {
        // ISO/IEC 11172-4 conformance bitstream, via minimp3's CC0 vectors.
        let frame = include_bytes!("../tests/data/ILL2_samples.bit");
        let mut data = frame.to_vec();
        data.extend_from_slice(frame);
        let mut pcm = Vec::new();
        let info = decode_to_pcm(&data, &mut pcm).unwrap();
        assert_eq!(info.sample_rate, 48000);
        assert_eq!(info.channels, 2);
        assert!(info.frames >= 1);
        assert_eq!(pcm.len(), info.bytes as usize);
        assert!(pcm.len() >= 4608);
        assert!(pcm.chunks_exact(2).any(|sample| sample != [0, 0]));
    }

    #[test]
    fn decodes_real_layer_three_pcm() {
        let data = include_bytes!("../tests/data/ILL2_layer3.bit");
        let mut pcm = Vec::new();
        let info = decode_to_pcm(data, &mut pcm).unwrap();
        assert_eq!(info.sample_rate, 48000);
        assert_eq!(info.channels, 2);
        assert_eq!(info.frames, 10);
        assert_eq!(pcm.len(), 46080);
        assert!(pcm.chunks_exact(2).any(|sample| sample != [0, 0]));
    }

    #[test]
    fn silence_encoding_round_trips_through_the_parser() {
        let mp3 = encode_silence(100);
        let found = frames(&mp3);
        assert_eq!(found.len(), 4);
        assert!(found.iter().all(|(_, header)| header.bitrate_kbps == 128));
        assert!(duration_ms(&mp3) >= 100);
    }

    #[test]
    fn wav_header_is_understood() {
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&36u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&44100u32.to_le_bytes());
        wav.extend_from_slice(&176400u32.to_le_bytes());
        wav.extend_from_slice(&4u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&4u32.to_le_bytes());
        wav.extend_from_slice(&[0, 0, 0, 0]);
        let info = parse_wav(&wav).unwrap();
        assert_eq!((info.sample_rate, info.channels, info.bits), (44100, 2, 16));
        assert!(parse_wav(b"not a wave").is_err());
    }

    #[test]
    fn playlists_and_transport_work() {
        let list = Playlist::parse(
            "# a comment\n/music/a.mp3\tAlpha\tA\tFirst\t120\n/music/b.mp3\tBeta\tB\tSecond\t95\n",
        );
        assert_eq!(list.tracks.len(), 2);
        assert_eq!(list.total_seconds(), 215);
        let mut jukebox = Jukebox::new(list);
        jukebox.play();
        assert_eq!(jukebox.current().unwrap().title, "Alpha");
        assert_eq!(jukebox.next().unwrap().title, "Beta");
        assert!(jukebox.next().is_none());
        assert_eq!(jukebox.state, super::PlayerState::Stopped);
        jukebox.repeat = true;
        assert_eq!(jukebox.next().unwrap().title, "Alpha");
        assert_eq!(jukebox.previous().unwrap().title, "Beta");
        jukebox.select(0);
        assert_eq!(jukebox.current().unwrap().path, "/music/a.mp3");
        jukebox.play();
        jukebox.pause();
        assert_eq!(jukebox.state, super::PlayerState::Paused);
        jukebox.pause();
        assert_eq!(jukebox.state, super::PlayerState::Playing);
    }
}
