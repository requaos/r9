//! Per-lane key hierarchy and anti-replay window (RFC §§3.3, 4.4).
//!
//! Every connection derives three independent lanes per direction — Control
//! (0), Metadata (1) and BulkPage (2) — from one HKDF-Extract of the
//! generation's session secret under its transcript hash.  The 19-byte
//! `info` block is the RFC's exact literal:
//!
//! ```text
//! "9P2000.aead" (11B) || 0x00 (1B) || direction (1B) ||
//! purpose (1B) || lane (1B) || generation_le (4B)
//! ```
//!
//! Purpose 1 gives the cipher key, 2 the MAC key and 3 the nonce prefix
//! (first four bytes). Distinct `info` values separate keys so each lane
//! can start its sequence counter at zero.
//!
//! [`LaneKeys`] wraps [`DirectionKeys`] without exposing key bytes.
//!
//! [`ReplayWindow`] is the 64-packet bitmap the RFC chooses for datagram
//! lanes: `check` is read-only and runs before the Payload MAC; `commit` runs
//! only after both MAC stages verify, so a forged packet cannot advance the
//! window.

use zeroize::Zeroizing;

use crate::key::Key;
use crate::session::DirectionKeys;

/// The RFC's Header MAC domain (RFC §4.2).
pub const HDR_MAC_DOMAIN: &[u8] = b"r9 hdr mac";
/// The RFC's Payload MAC domain (RFC §4.2).
pub const PKT_MAC_DOMAIN: &[u8] = b"r9 pkt mac";
/// The re-key acknowledgement domain (RFC §6.3.5).
pub const REKEY_ACK_DOMAIN: &[u8] = b"r9 rekey ack";
/// The volume-scoped stateless capability domain (RFC §5.2).
pub const STATELESS_CAP_DOMAIN: &[u8] = b"r9 stateless cap";

/// The 11-byte dialect label at the head of every derivation `info`.
const LANE_LABEL: &[u8; 11] = b"9P2000.aead";
/// The derivation `info` length: 11 label + 1 separator + 4 fields.
const INFO_LEN: usize = 19;

/// The logical transport lanes (RFC §3.3).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MeshLane {
    /// P0: version, auth, re-key, flush and lease control.
    Control = 0,
    /// P1: walks, opens, stats, clunks and compound scripts.
    Metadata = 1,
    /// P2: page-aligned reads/writes, streams and the pager's frames.
    BulkPage = 2,
}

impl MeshLane {
    /// The number of lanes.
    pub const COUNT: usize = 3;
    /// Every lane, in wire order.
    pub const ALL: [MeshLane; Self::COUNT] =
        [MeshLane::Control, MeshLane::Metadata, MeshLane::BulkPage];

    /// The lane named by a wire byte, or `None` outside 0..=2.
    pub const fn from_u8(value: u8) -> Option<MeshLane> {
        match value {
            0 => Some(MeshLane::Control),
            1 => Some(MeshLane::Metadata),
            2 => Some(MeshLane::BulkPage),
            _ => None,
        }
    }
}

/// The direction byte in every derivation `info` (RFC §3.3).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Direction {
    /// Client to server (`0x01`).
    ClientToServer = 0x01,
    /// Server to client (`0x02`).
    ServerToClient = 0x02,
}

impl Direction {
    /// The direction byte in the derivation `info`.
    pub const fn byte(self) -> u8 {
        self as u8
    }
}

/// How a lane's sequence numbers are checked (RFC §4.4).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum TransportSemantics {
    /// Strict `seq == expected` for TCP, VirtIO-vsock and the Control lane.
    ReliableOrdered,
    /// A 64-packet sliding bitmap for Metadata and BulkPage datagrams.
    DatagramSlidingWindow,
}

/// Why a sequence number is refused.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ReplayError {
    /// `u64::MAX` is never a valid transmitted sequence number.
    SequenceExhausted,
    /// A duplicate, an ancient frame or a reliable-lane gap.
    ReplayOrOutOfOrder(u64),
}

/// One generation's keys for one `(direction, lane)` pair.
///
/// The fields are the wrapped direction keys; there is no accessor that
/// returns key bytes.
#[derive(Clone)]
pub struct LaneKeys {
    keys: DirectionKeys,
}

impl LaneKeys {
    /// Wrap one direction's keys as lane Control (the tracer's thin path and
    /// derivation are the callers; the bytes stay private).
    pub fn from_direction(keys: DirectionKeys) -> LaneKeys {
        LaneKeys { keys }
    }

    /// The wrapped direction's key operations, for the tracer's thin path
    /// (key bytes stay private).
    pub fn as_direction(&self) -> &DirectionKeys {
        &self.keys
    }

    /// The 12-byte ChaCha20 nonce for `seq_nonce`: the 4-byte prefix then the
    /// sequence little-endian (RFC §3.3).
    pub fn build_nonce(&self, seq_nonce: u64) -> [u8; 12] {
        self.keys.nonce(seq_nonce)
    }

    /// XOR this lane's ChaCha20 keystream at `counter` into `buf`.
    pub fn keystream(&self, seq_nonce: u64, counter: u32, buf: &mut [u8]) -> crate::Result<()> {
        self.keys.keystream(seq_nonce, counter, buf)
    }

    /// The 16-byte Keyed BLAKE3 Header MAC of `data` under `"r9 hdr mac"`.
    pub fn header_mac(&self, data: &[u8]) -> [u8; 16] {
        let full = self.keys.domain_tag(HDR_MAC_DOMAIN, data);
        let mut tag = [0u8; 16];
        tag.copy_from_slice(&full[..16]);
        tag
    }

    /// Verify a 16-byte Header MAC in constant time.
    pub fn verify_header_mac(&self, data: &[u8], tag: &[u8; 16]) -> crate::Result<()> {
        self.keys.verify_domain_tag(HDR_MAC_DOMAIN, data, tag)
    }

    /// The 32-byte Keyed BLAKE3 Payload MAC of `data` under `"r9 pkt mac"`.
    pub fn payload_mac(&self, data: &[u8]) -> [u8; 32] {
        self.keys.domain_tag(PKT_MAC_DOMAIN, data)
    }

    /// Verify a 32-byte Payload MAC in constant time.
    pub fn verify_payload_mac(&self, data: &[u8], tag: &[u8; 32]) -> crate::Result<()> {
        self.keys.verify_domain_tag(PKT_MAC_DOMAIN, data, tag)
    }

    /// The re-key confirm value under this lane's MAC key (RFC §6.3.5).
    pub fn rekey_confirm(&self, generation: u32) -> [u8; 32] {
        self.keys.rekey_confirm(generation)
    }

    /// Verify a re-key confirm value in constant time.
    pub fn verify_rekey_confirm(
        &self,
        generation: u32,
        confirm: &[u8; 32],
    ) -> crate::Result<()> {
        self.keys.verify_rekey_confirm(generation, confirm)
    }

    /// Overwrite this lane's cipher key, MAC key and nonce prefix with zeros.
    pub fn zeroize(&mut self) {
        self.keys.zeroize();
    }

    /// Whether every key and prefix byte this lane holds is zero.
    pub fn is_zeroized(&self) -> bool {
        self.keys.is_zeroized()
    }
}

/// Both directions' three lanes at one generation.
#[derive(Clone)]
pub struct LaneSessionKeys {
    /// Client-to-server lanes, in [`MeshLane::ALL`] order.
    pub c2s: [LaneKeys; MeshLane::COUNT],
    /// Server-to-client lanes, in [`MeshLane::ALL`] order.
    pub s2c: [LaneKeys; MeshLane::COUNT],
}

impl LaneSessionKeys {
    /// Overwrite every lane in both directions.
    pub fn zeroize(&mut self) {
        for keys in &mut self.c2s {
            keys.zeroize();
        }
        for keys in &mut self.s2c {
            keys.zeroize();
        }
    }

    /// Whether both directions' lanes are all zero.
    pub fn is_zeroized(&self) -> bool {
        self.c2s.iter().all(LaneKeys::is_zeroized) && self.s2c.iter().all(LaneKeys::is_zeroized)
    }
}

/// Derive all six lane key sets for `generation` (RFC §3.3).
///
/// The extract uses the transcript hash as salt and the session secret as
/// input keying material; each lane then expands its own three purposes.
pub fn derive_lanes(
    secret: &Key,
    transcript: &[u8; 32],
    generation: u32,
) -> LaneSessionKeys {
    let prk = Zeroizing::new(crate::kdf::hkdf_extract(transcript, secret.bytes()));
    LaneSessionKeys {
        c2s: MeshLane::ALL.map(|lane| derive_lane(&prk, Direction::ClientToServer, lane, generation)),
        s2c: MeshLane::ALL.map(|lane| derive_lane(&prk, Direction::ServerToClient, lane, generation)),
    }
}

/// Derive one `(direction, lane, generation)` key set from the PRK.
fn derive_lane(
    prk: &[u8; crate::kdf::SHA256_LEN],
    direction: Direction,
    lane: MeshLane,
    generation: u32,
) -> LaneKeys {
    let mut info = [0u8; INFO_LEN];
    info[..LANE_LABEL.len()].copy_from_slice(LANE_LABEL);
    // info[11] is the zero separator.
    info[12] = direction.byte();
    info[14] = lane as u8;
    info[15..19].copy_from_slice(&generation.to_le_bytes());

    let mut cipher = Zeroizing::new([0u8; 32]);
    info[13] = 0x01;
    expand(prk, &info, &mut cipher[..]);

    let mut mac = Zeroizing::new([0u8; 32]);
    info[13] = 0x02;
    expand(prk, &info, &mut mac[..]);

    let mut prefix_full = Zeroizing::new([0u8; 32]);
    info[13] = 0x03;
    expand(prk, &info, &mut prefix_full[..]);
    let prefix = [prefix_full[0], prefix_full[1], prefix_full[2], prefix_full[3]];

    LaneKeys::from_direction(DirectionKeys::from_parts(*cipher, *mac, prefix))
}

/// Expand `out` from `prk` under one 19-byte `info`.
fn expand(prk: &[u8; crate::kdf::SHA256_LEN], info: &[u8; INFO_LEN], out: &mut [u8]) {
    crate::kdf::hkdf_expand(prk, info, out)
        .expect("a 32-byte HKDF-SHA256 expand is within the 255 x 32 RFC 5869 limit");
}

/// The 64-packet anti-replay tracker (RFC §4.4).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct ReplayWindow {
    initialized: bool,
    highest_seq: u64,
    /// Bit 0 is `highest_seq`; bit k is `highest_seq - k`.
    bitmap: u64,
}

impl ReplayWindow {
    /// A fresh, empty window.
    pub const fn new() -> ReplayWindow {
        ReplayWindow { initialized: false, highest_seq: 0, bitmap: 0 }
    }

    /// The read-only check Stage 1 runs before the Payload MAC.
    pub const fn check(&self, seq: u64, mode: TransportSemantics) -> Result<(), ReplayError> {
        if seq == u64::MAX {
            return Err(ReplayError::SequenceExhausted);
        }
        match mode {
            TransportSemantics::ReliableOrdered => {
                let expected = if self.initialized { self.highest_seq + 1 } else { 0 };
                if seq != expected {
                    return Err(ReplayError::ReplayOrOutOfOrder(seq));
                }
                Ok(())
            }
            TransportSemantics::DatagramSlidingWindow => {
                if !self.initialized || seq > self.highest_seq {
                    return Ok(());
                }
                let delta = self.highest_seq - seq;
                if delta >= 64 || ((self.bitmap >> delta) & 1) != 0 {
                    return Err(ReplayError::ReplayOrOutOfOrder(seq));
                }
                Ok(())
            }
        }
    }

    /// Commit a verified sequence number.
    pub fn commit(&mut self, seq: u64) {
        if !self.initialized {
            self.initialized = true;
            self.highest_seq = seq;
            self.bitmap = 1;
            return;
        }
        if seq > self.highest_seq {
            let shift = seq - self.highest_seq;
            self.bitmap = if shift >= 64 { 1 } else { (self.bitmap << shift) | 1 };
            self.highest_seq = seq;
        } else {
            let delta = self.highest_seq - seq;
            if delta < 64 {
                self.bitmap |= 1u64 << delta;
            }
        }
    }

    /// Whether a sequence has been committed (used by tests and diagnostics).
    pub const fn contains(&self, seq: u64) -> bool {
        if !self.initialized || seq > self.highest_seq {
            return false;
        }
        let delta = self.highest_seq - seq;
        delta < 64 && ((self.bitmap >> delta) & 1) != 0
    }

    /// Whether a refused sequence was already seen rather than skipped.
    pub const fn is_duplicate(&self, seq: u64, mode: TransportSemantics) -> bool {
        match mode {
            TransportSemantics::ReliableOrdered => {
                let expected =
                    if self.initialized { self.highest_seq.saturating_add(1) } else { 0 };
                seq < expected || self.contains(seq)
            }
            TransportSemantics::DatagramSlidingWindow => self.contains(seq),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret() -> Key {
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = i as u8;
        }
        Key::from_bytes(bytes)
    }

    fn transcript() -> [u8; 32] {
        let mut bytes = [0u8; 32];
        for (i, byte) in bytes.iter_mut().enumerate() {
            *byte = 0x20 + i as u8;
        }
        bytes
    }

    #[test]
    fn session_lane_derivation_is_disjoint_across_lanes_and_directions() {
        let keys = derive_lanes(&secret(), &transcript(), 0);
        let mut seen = Vec::new();
        for lane in MeshLane::ALL {
            let mut block = [0u8; 64];
            keys.c2s[lane as usize].keystream(0, 0, &mut block).expect("one block");
            assert!(!seen.contains(&block), "lane {lane:?} repeats a keystream");
            seen.push(block);
            let mut other = [0u8; 64];
            keys.s2c[lane as usize].keystream(0, 0, &mut other).expect("one block");
            assert_ne!(block, other, "lane {lane:?} repeats across directions");
        }
    }

    #[test]
    fn session_lane_replay_window_is_exactly_64_deep() {
        let mut window = ReplayWindow::new();
        assert_eq!(window.check(0, TransportSemantics::DatagramSlidingWindow), Ok(()));
        window.commit(0);
        assert!(window.check(0, TransportSemantics::DatagramSlidingWindow).is_err());
        assert_eq!(window.check(63, TransportSemantics::DatagramSlidingWindow), Ok(()));
        window.commit(63);
        assert!(window.check(0, TransportSemantics::DatagramSlidingWindow).is_err());
        assert_eq!(window.check(1, TransportSemantics::DatagramSlidingWindow), Ok(()));
        assert_eq!(window.check(64, TransportSemantics::DatagramSlidingWindow), Ok(()));
        window.commit(64);
        assert!(window.check(0, TransportSemantics::DatagramSlidingWindow).is_err());
    }

    #[test]
    fn session_lane_reliable_order_rejects_gaps() {
        let mut window = ReplayWindow::new();
        assert_eq!(window.check(0, TransportSemantics::ReliableOrdered), Ok(()));
        window.commit(0);
        assert!(window.check(2, TransportSemantics::ReliableOrdered).is_err());
        assert_eq!(window.check(1, TransportSemantics::ReliableOrdered), Ok(()));
        window.commit(1);
        assert!(window.check(1, TransportSemantics::ReliableOrdered).is_err());
    }
}
