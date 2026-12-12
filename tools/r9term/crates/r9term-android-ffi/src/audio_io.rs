//! A bounded S16LE PCM queue between `/mnt/term/dev/audio` and Android's
//! `AudioTrack` sink.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

/// Default queue cap: one second of 48 kHz stereo S16LE.
pub const DEFAULT_PCM_CAPACITY: usize = 48_000 * 2 * 2;
/// The fixed Android sink format.
pub const PCM_SAMPLE_RATE: u32 = 48_000;
/// The fixed Android sink channel count.
pub const PCM_CHANNELS: u16 = 2;
/// The fixed Android sink sample width.
pub const PCM_BITS_PER_SAMPLE: u16 = 16;

/// A non-blocking PCM ring with drop accounting.
pub struct PcmQueue {
    capacity: usize,
    bytes: Mutex<VecDeque<u8>>,
    dropped: AtomicU64,
}

impl Default for PcmQueue {
    fn default() -> Self {
        Self::new(DEFAULT_PCM_CAPACITY)
    }
}

impl PcmQueue {
    /// A queue holding at most `capacity` bytes.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(4),
            bytes: Mutex::new(VecDeque::with_capacity(capacity.min(1 << 20))),
            dropped: AtomicU64::new(0),
        }
    }

    /// Append PCM, dropping the oldest whole samples when full.
    pub fn push(&self, pcm: &[u8]) -> usize {
        let mut queue = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        let mut accepted = pcm.len();
        if accepted > self.capacity {
            let skip = accepted - self.capacity;
            self.dropped.fetch_add(skip as u64, Ordering::Relaxed);
            accepted = self.capacity;
            let tail = &pcm[skip..];
            while queue.len() + tail.len() > self.capacity {
                queue.pop_front();
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
            for &byte in tail {
                queue.push_back(byte);
            }
        } else {
            for &byte in pcm {
                if queue.len() == self.capacity {
                    queue.pop_front();
                    self.dropped.fetch_add(1, Ordering::Relaxed);
                }
                queue.push_back(byte);
            }
        }
        accepted
    }

    /// Copy up to `out.len()` bytes, oldest first.
    pub fn drain(&self, out: &mut [u8]) -> usize {
        let mut queue = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        let n = out.len().min(queue.len());
        for slot in out.iter_mut().take(n) {
            *slot = queue.pop_front().expect("counted");
        }
        n
    }

    /// The queued byte count.
    pub fn len(&self) -> usize {
        self.bytes.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Total bytes discarded because the sink fell behind.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Queue duration in whole 20 ms frames.
    pub fn frames_20ms(&self) -> usize {
        let frame_bytes = usize::from(PCM_CHANNELS) * 2;
        self.len() / (48_000 / 50 * frame_bytes).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_is_fifo_and_bounded_with_drop_accounting() {
        let q = PcmQueue::new(8);
        assert_eq!(q.push(&[1, 2, 3, 4]), 4);
        let mut out = [0u8; 2];
        assert_eq!(q.drain(&mut out), 2);
        assert_eq!(out, [1, 2]);
        assert_eq!(q.len(), 2);

        q.push(&[5; 10]);
        assert_eq!(q.len(), 8);
        assert_eq!(q.dropped(), 4);
        let mut all = [0u8; 8];
        assert_eq!(q.drain(&mut all), 8);
        assert_eq!(all, [5; 8]);
    }

    #[test]
    fn oversized_push_keeps_the_tail_and_counts_the_drop() {
        let q = PcmQueue::new(4);
        assert_eq!(q.push(&[1, 2, 3, 4, 5, 6]), 4);
        assert_eq!(q.dropped(), 2);
        let mut out = [0u8; 4];
        q.drain(&mut out);
        assert_eq!(out, [3, 4, 5, 6]);
        assert_eq!(PCM_SAMPLE_RATE, 48_000);
        assert_eq!(q.frames_20ms(), 0);
    }
}
