//! The saturating multi-client PCM mixer: every open `/dev/audio` fid is a
//! stream with its own volume and mute, and one mix pass sums the streams
//! on the 24-bit sample scale (`docs/r9-network-audio.md` §5.1).

use std::collections::BTreeMap;

use crate::ring::{MAX_CHANNELS, MAX_SAMPLE, MIN_SAMPLE, PcmFormat, PcmRing};

#[derive(Clone, Debug)]
struct Stream {
    ring: PcmRing,
    volume: u8,
    muted: bool,
}

/// A set of independent client streams summed into one output.
#[derive(Clone, Debug)]
pub struct Mixer {
    format: PcmFormat,
    streams: BTreeMap<u32, Stream>,
}

impl Mixer {
    /// An empty mixer for `format`.
    pub fn new(format: PcmFormat) -> Mixer {
        Mixer { format, streams: BTreeMap::new() }
    }

    /// The device format.
    pub fn format(&self) -> PcmFormat {
        self.format
    }

    /// The number of live client streams.
    pub fn stream_count(&self) -> usize {
        self.streams.len()
    }

    /// The live streams' identifiers.
    pub fn stream_ids(&self) -> Vec<u32> {
        self.streams.keys().copied().collect()
    }

    /// Open a stream with a ring of `capacity_frames`; `false` when the
    /// identifier is already in use.
    pub fn add_stream(&mut self, id: u32, capacity_frames: usize) -> bool {
        if self.streams.contains_key(&id) {
            return false;
        }
        match PcmRing::new(self.format, capacity_frames) {
            Ok(ring) => {
                self.streams.insert(id, Stream { ring, volume: 100, muted: false });
                true
            }
            Err(_) => false,
        }
    }

    /// Close a stream; `true` when it was open.
    pub fn remove_stream(&mut self, id: u32) -> bool {
        self.streams.remove(&id).is_some()
    }

    /// The bytes of ring room left on one stream.
    pub fn free_bytes(&self, id: u32) -> Option<usize> {
        self.streams.get(&id).map(|stream| stream.ring.free() * self.format.frame_bytes())
    }

    /// Queue wire-format PCM on one stream. The answer is the whole-frame
    /// bytes taken; an unknown stream takes nothing.
    pub fn write(&mut self, id: u32, pcm: &[u8]) -> usize {
        match self.streams.get_mut(&id) {
            Some(stream) => stream.ring.push_bytes(pcm),
            None => 0,
        }
    }

    /// Set one stream's volume, 0–100.
    pub fn set_volume(&mut self, id: u32, percent: u8) -> bool {
        match self.streams.get_mut(&id) {
            Some(stream) => {
                stream.volume = percent.min(100);
                true
            }
            None => false,
        }
    }

    /// One stream's volume.
    pub fn volume(&self, id: u32) -> Option<u8> {
        self.streams.get(&id).map(|stream| stream.volume)
    }

    /// Mute or unmute one stream.
    pub fn set_muted(&mut self, id: u32, muted: bool) -> bool {
        match self.streams.get_mut(&id) {
            Some(stream) => {
                stream.muted = muted;
                true
            }
            None => false,
        }
    }

    /// Whether one stream is muted.
    pub fn muted(&self, id: u32) -> Option<bool> {
        self.streams.get(&id).map(|stream| stream.muted)
    }

    /// Mix `frames` frames into `out`, which is interleaved and at least
    /// `frames * channels` samples. Streams with no frames contribute
    /// silence; the sum saturates at the 24-bit limits.
    pub fn mix_into(&mut self, frames: usize, out: &mut [i32]) -> usize {
        let channels = self.format.channels as usize;
        let frames = frames.min(out.len() / channels);
        let mut frame = [0i32; MAX_CHANNELS];
        for index in 0..frames {
            let mut sum = [0i64; MAX_CHANNELS];
            for stream in self.streams.values_mut() {
                stream.ring.pop_frame(&mut frame);
                if stream.muted {
                    continue;
                }
                for channel in 0..channels {
                    sum[channel] += frame[channel] as i64 * stream.volume as i64 / 100;
                }
            }
            let at = index * channels;
            for channel in 0..channels {
                out[at + channel] = sum[channel].clamp(MIN_SAMPLE as i64, MAX_SAMPLE as i64) as i32;
            }
        }
        frames
    }

    /// Mix `frames` frames into wire-format bytes.
    pub fn mix_bytes(&mut self, frames: usize, out: &mut [u8]) -> usize {
        let channels = self.format.channels as usize;
        let frame_bytes = self.format.frame_bytes();
        let frames = frames.min(out.len() / frame_bytes);
        let mut samples = vec![0i32; frames * channels];
        self.mix_into(frames, &mut samples);
        for (index, frame) in samples.chunks_exact(channels).enumerate() {
            crate::ring::encode_frame(
                self.format,
                frame,
                &mut out[index * frame_bytes..(index + 1) * frame_bytes],
            );
        }
        frames * frame_bytes
    }
}
