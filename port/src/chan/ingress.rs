//! Detailed ingress rejection outcomes (P0.4).
//!
//! The lossy datagram paths need to distinguish a Stage-1 failure from a
//! Stage-2 payload MAC failure without turning the receiver's detailed
//! knowledge into a session teardown.  Callers that need the historic
//! fail-closed behaviour wrap these outcomes in `Closed`.

use crypto::lane::MeshLane;

use super::wire;

/// The header sequence number when a bounded size prefix and full header are
/// available; `None` when the packet is too short or its Size is invalid.
pub(crate) fn attempted_sequence(buf: &[u8], msize: u32) -> Option<u64> {
    if buf.len() < super::HEADER_LEN {
        return None;
    }
    let prefix: [u8; 4] = buf[..4].try_into().ok()?;
    wire::frame_size(&prefix, msize).ok()?;
    let header: &[u8; super::HEADER_LEN] = buf[..super::HEADER_LEN].try_into().ok()?;
    Some(wire::Header::decode(header).seq)
}

/// Where in the two-stage ingress a packet was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IngressStage {
    /// The size prefix or claimed frame size failed structural bounds.
    FrameSize,
    /// The fixed header or authenticated header rules failed.
    Header,
    /// The replay window refused the sequence number.
    Replay,
    /// Stage 1 Header MAC verification failed.
    HeaderMac,
    /// Extension TLVs were malformed or unknown mandatory bits were set.
    Extensions,
    /// Frame flags disagreed with the data layout or sparse policy.
    Layout,
    /// Stage 2 Payload MAC verification failed.
    PayloadMac,
    /// Inline decryption or sparse expansion failed.
    Decrypt,
    /// Body-level validation failed after authentication.
    Body,
}

/// A structured ingress rejection.  It carries no plaintext or key-derived
/// bytes: only routing metadata already present in the authenticated or
/// attempted packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IngressReject {
    /// The stage that rejected the packet.
    pub stage: IngressStage,
    /// The session generation active during the attempt.
    pub generation: u32,
    /// The lane the packet was offered on.
    pub lane: MeshLane,
    /// The sequence number parsed from the header, when available.
    pub sequence: Option<u64>,
    /// Whether replay-window checking classified the sequence as a duplicate.
    pub duplicate: bool,
    /// True only when Stage 1 passed and Stage 2 Payload MAC failed.
    pub payload_mac_failed: bool,
    /// True only when an authenticated `EXT_DEADLINE` record was already expired.
    pub deadline_expired: bool,
}

impl IngressReject {
    /// Construct a rejection with the common fields filled in.
    pub const fn new(stage: IngressStage, generation: u32, lane: MeshLane) -> IngressReject {
        IngressReject {
            stage,
            generation,
            lane,
            sequence: None,
            duplicate: false,
            payload_mac_failed: false,
            deadline_expired: false,
        }
    }

    /// Attach the sequence number observed in the header.
    pub const fn with_sequence(mut self, sequence: u64) -> IngressReject {
        self.sequence = Some(sequence);
        self
    }

    /// Mark the rejection as a replay-window duplicate.
    pub const fn duplicate(mut self) -> IngressReject {
        self.duplicate = true;
        self
    }

    /// Mark the rejection as a verified-header / failed-payload MAC outcome.
    pub const fn payload_mac(mut self) -> IngressReject {
        self.stage = IngressStage::PayloadMac;
        self.payload_mac_failed = true;
        self
    }

    /// Mark the rejection as an authenticated expired relative deadline.
    pub const fn mark_deadline_expired(mut self) -> IngressReject {
        self.deadline_expired = true;
        self
    }
}
