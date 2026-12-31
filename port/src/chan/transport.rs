//! transport — the connection engine: the plain-framed handshake, the
//! session, sealing and opening, and the single fail-closed path
//! (WIRE-03, WIRE-05, WIRE-11; D-07, D-15 to D-21, D-26).
//!
//! # The handshake (D-16, D-17)
//!
//! `Tversion` / `Rversion`, `Tauth` / `Rauth` and the auth-fid `Twrite` /
//! `Rwrite` and `Tread` / `Rread` exchange round travel in plain 9P2000
//! framing.  Every one of those messages, whole, sent or received, in wire
//! order, is absorbed by [`Handshake::absorb_plain`] into the unkeyed BLAKE3
//! transcript; [`Handshake::finish`] mixes that transcript into the key
//! derivation.  The handshake is strictly serial — one request outstanding at
//! a time — so both ends absorb the same bytes in the same order, and an
//! altered version string or msize gives the two ends different keys.
//!
//! The session secret is injected behind [`SessionExchange`]: the transport is
//! handed 32 bytes. Authentication policy belongs to the exchange provider.
//!
//! # The receive order (D-07, D-26)
//!
//! [`Session::open_lane`] checks the bounded header and probes the replay
//! window without advancing it. The Header MAC must verify before TLV
//! parsing. If `HAS_PAYLOAD` is set, the Payload MAC must verify before
//! inline decryption or sequence commit. BulkPage can defer decryption.
//!
//! # The per-lane sequence checks (DIST-13, RFC §4.4)
//!
//! `ReliableOrdered` requires the next sequence; `DatagramSlidingWindow`
//! accepts unseen packets in a 64-packet window. `open_lane` treats a
//! replay failure as fatal. `open_lane_lossy` drops the datagram instead.
//!
//! # In-band re-keying (WIRE-04, D-18 to D-21)
//!
//! Either end starts a fresh `Tauth` exchange in band when its send counter
//! reaches `rekey_after_packets`; the exchange derives generation `g + 1` and
//! each direction cuts over under its own marker and acknowledgement, with an
//! acknowledgement deadline the caller's `now` drives.  A sender that would
//! reach `SEQ_HARD_LIMIT` with no new keys closes instead of wrapping.  A
//! connection owner must call `poll(now)` periodically so a withheld
//! acknowledgement closes the session. [`crate::devmnt::poll_sessions`]
//! passes monotonic milliseconds to registered pollers.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::key::Key;
use crypto::lane::{self, LaneKeys, MeshLane, ReplayWindow, TransportSemantics};
use crypto::session::{Direction, DirectionKeys, Transcript};
use ds::bulk::Layout;
use ds::rate_ring::{RateAccumulatorRing, RateRingSnapshot};

use crate::dat::Qid;
use crate::mcslock::{Lock, LockNode};

use crate::features::{FEAT_MULTIPATH, FEAT_SACK_NACK, FeatureMask};

use super::ingress::{self, IngressReject, IngressStage};
use super::msg;
use super::reliability::{
    AckScope, MAX_RETAINED_BYTES_CEILING, ReliableReceiver, ReliabilityError, RetainedStore,
    TransportIdentity,
};
use super::tlv::{self, Exts};
use super::wire::{
    self, Header, Unverified, Verified, check_header_with_features, frame_size, packet_len,
};
use super::{
    AFID_REKEY, EXT_KNOWN, EXT_MANDATORY_MASK, EXT_SACK_NACK, HEADER_LEN, HEADER_MAC_LEN,
    MIN_PACKET_LEN, NOTAG, PAGE_LEN, PAYLOAD_MAC_LEN,
};

mod sparse;

/// The auth fid the in-band re-key exchange rides (RFC §4.3, settling D-06).
///
/// `0xFFFF_FFFD` is two below `devmnt::NOFID`; `0xFFFF_FFFE` is
/// `FID_CURRENT`, so the two sentinels never collide.
const REKEY_AFID: u32 = AFID_REKEY;

/// The reserved tag every in-band exchange message carries (P9).
///
/// Ordinary requests cannot use `NOTAG`.
/// The same constant rebuilds the frame both ends absorb into the re-key
/// transcript, so the two transcripts agree byte for byte.
const REKEY_EXCHANGE_TAG: u16 = crate::devmnt::NOTAG;

/// The tag the re-key control messages (`Trekey` / `Rrekey`) carry (P3, P9).
const REKEY_TAG: u16 = crate::devmnt::NOTAG;

/// The sequence number that is never sent (P3, D-19).
///
/// A sender whose counter reaches this value with no new keys installed closes
/// the connection rather than wrap.
pub const SEQ_HARD_LIMIT: u64 = u64::MAX;

/// The O(1) three-lane egress scheduler (RFC §6.3.2): Control, Metadata and
/// BulkPage in one occupancy word, with a starvation bound for bulk traffic.
#[derive(Clone, Copy, Debug, Default)]
pub struct LaneScheduler {
    pending: u8,
    bulk_waited: u8,
}

impl LaneScheduler {
    /// A scheduler with no lane waiting.
    pub fn new() -> LaneScheduler {
        LaneScheduler::default()
    }

    /// Record one ready packet on `lane`.
    pub fn mark(&mut self, lane: MeshLane) {
        self.pending |= 1 << lane as u8;
    }

    /// The current 3-bit occupancy mask (host pins and observability).
    pub fn pending_mask(&self) -> u8 {
        self.pending
    }

    /// Pop the next lane in O(1).  Control and Metadata beat BulkPage, but a
    /// bulk lane that has waited two rounds wins the third.
    pub fn next(&mut self) -> Option<MeshLane> {
        if self.pending == 0 {
            return None;
        }
        const BULK: u8 = 1 << MeshLane::BulkPage as u8;
        if self.pending & !BULK != 0 {
            if self.pending & BULK != 0 && self.bulk_waited >= 2 {
                self.bulk_waited = 0;
                self.pending &= !BULK;
                return Some(MeshLane::BulkPage);
            }
            let bit = (self.pending & !BULK).trailing_zeros() as u8;
            self.pending &= !(1 << bit);
            if self.pending & BULK != 0 {
                self.bulk_waited = self.bulk_waited.saturating_add(1);
            } else {
                self.bulk_waited = 0;
            }
            return Some(match bit {
                0 => MeshLane::Control,
                1 => MeshLane::Metadata,
                _ => MeshLane::BulkPage,
            });
        }
        self.bulk_waited = 0;
        self.pending &= !BULK;
        Some(MeshLane::BulkPage)
    }
}

/// One message handed to the re-key router: its wire tag beside its decoded
/// body (DECISION P9).
///
/// The tag is the discriminator: a sealed message is in-band exchange traffic
/// only when its tag is [`crate::devmnt::NOTAG`] and its type is one of the
/// exchange or control types.  The caller opens the packet, decodes the body
/// and passes both here; a message [`is_rekey_traffic`] rejects belongs to the
/// caller's 9P layer and must never reach the re-key state machine.
pub struct RekeyIncoming<'a> {
    /// The packet header `Tag`.
    pub tag: u16,
    /// The decoded message body.
    pub message: &'a msg::Msg,
}

/// The retiring-generation drain seam for a generation cutover (DIST-16).
///
/// The callback receives the generation being retired and that generation's
/// receive-direction lane keys.  It runs before those keys are zeroized, so a
/// `BulkPage` backing table can materialize every still-sealed frame under the
/// exact keys the wire sealed it with.
pub type RetiringDrain<'a> =
    &'a mut dyn FnMut(u32, &[LaneKeys; MeshLane::COUNT]) -> core::result::Result<(), Closed>;

/// Whether a sealed message is in-band re-key traffic (DECISION P9).
///
/// True only under the reserved tag `NOTAG` (P9): for the control messages
/// `Trekey`/`Rrekey` (P3), and for the six exchange messages, where `Tauth`,
/// `Twrite` and `Tread` must additionally name the reserved afid.  The owner's
/// P9 amendment extends the same rule to `Tstream` (reserved tag and the
/// exchange afid in its 8-byte `FidHandle`) and `Rstream` (reserved tag; it
/// carries no fid), and its second amendment adds `Tcompound`/`Rcompound`
/// (reserved tag; neither carries a top-level fid, so the tag alone identifies
/// them).  A message this function rejects belongs to the caller's 9P
/// layer: it is never absorbed, never advances the exchange and never closes
/// the connection because an exchange is in flight.
pub fn is_rekey_traffic(tag: u16, message: &msg::Msg) -> bool {
    if tag != REKEY_EXCHANGE_TAG {
        return false;
    }
    match message {
        msg::Msg::Trekey { .. } | msg::Msg::Rrekey { .. } => true,
        msg::Msg::Tauth { afid, .. } => *afid == REKEY_AFID,
        // `Rauth` carries only a qid; `Rwrite` and `Rread` carry no fid, so the
        // reserved tag identifies all three.
        msg::Msg::Rauth { .. } => true,
        msg::Msg::Twrite { fid, .. } | msg::Msg::Tread { fid, .. } => *fid == REKEY_AFID,
        msg::Msg::Rwrite { .. } | msg::Msg::Rread { .. } => true,
        msg::Msg::Tstream { fid_handle, .. } => *fid_handle == exchange_stream_handle(),
        msg::Msg::Rstream { .. } => true,
        // Neither compound message carries a top-level fid, so the reserved tag
        // alone puts it in exchange space (P9 second amendment). The exchange
        // does not dispatch these types today, so `rekey_handle` closes on one
        // rather than absorb it; classifying it here keeps that decision
        // explicit instead of leaving it to the catch-all.
        msg::Msg::Tcompound { .. } | msg::Msg::Rcompound { .. } => true,
        _ => false,
    }
}

/// The P9 afid as the 8-byte `FidHandle` a `Tstream` body names: the afid
/// little-endian in the first four bytes, the remaining four zero (P9).
fn exchange_stream_handle() -> [u8; 8] {
    let mut handle = [0u8; 8];
    handle[..4].copy_from_slice(&REKEY_AFID.to_le_bytes());
    handle
}

/// The state of a direction's superseded (old-generation) key slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Superseded {
    /// The direction has not cut over; no old keys are held.
    None,
    /// The old keys are still live: the sender between its marker and the ack.
    Held,
    /// The old keys were zeroized: the receiver at the marker, or the sender
    /// after a valid acknowledgement.
    Zeroized,
}

/// The index of a direction in the pending-key array.
fn dir_index(direction: Direction) -> usize {
    match direction {
        Direction::ClientToServer => 0,
        Direction::ServerToClient => 1,
    }
}

/// The direction a `Role` sends in.
fn send_direction_of(role: Role) -> Direction {
    match role {
        Role::Client => Direction::ClientToServer,
        Role::Server => Direction::ServerToClient,
    }
}

/// Where the in-band re-key exchange stands at this end (D-18, RESEARCH Pattern 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExPhase {
    Idle,
    /// Client sent `Tauth`, awaiting `Rauth`.
    AwaitingRauth,
    /// Client sent `Twrite`, awaiting `Rwrite`.
    AwaitingRwrite,
    /// Client sent `Tread`, awaiting `Rread`.
    AwaitingRread,
    /// Server sent `Rauth`, awaiting `Twrite`.
    AwaitingTwrite,
    /// Server sent `Rwrite`, awaiting `Tread`.
    AwaitingTread,
    /// The exchange finished and the pending keys were derived.
    Done,
}

/// The re-key state: the running exchange, the pending keys, the superseded
/// receive slot and the flags that decide when the next marker goes out.
struct Rekey {
    /// The derived generation `g + 1` keys, one slot per direction, each
    /// holding all three lanes.
    pending: [Option<[LaneKeys; MeshLane::COUNT]>; 2],
    /// The chained transcript of the exchange in progress.
    transcript: Option<Transcript>,
    /// Our secret from the seam, once it returned `Done`.
    secret: Option<Key>,
    /// The bytes this end's seam most recently produced (the server's `Rread`).
    out: Vec<u8>,
    /// The generation-`g` transcript hash to restore when a candidate is cancelled.
    previous_transcript: Option<[u8; 32]>,
    /// When the drain for our own marker began, in the caller's `now` milliseconds.
    drain_started_ms: Option<u64>,
    /// The last candidate generation cancelled by either peer.
    last_cancelled: Option<u32>,
    phase: ExPhase,
    /// An exchange is running at this end.
    active: bool,
    /// This end asked the peer to start an exchange (server threshold).
    request_sent: bool,
    /// The exchange finished and the pending keys are set.
    ready: bool,
    /// This end has sent its own direction's marker for this generation.
    own_marker_sent: bool,
    /// The old receive lanes of the direction that was cut over.
    recv_superseded: Option<[LaneKeys; MeshLane::COUNT]>,
}

impl Rekey {
    fn new() -> Rekey {
        Rekey {
            pending: [None, None],
            transcript: None,
            secret: None,
            out: Vec::new(),
            previous_transcript: None,
            drain_started_ms: None,
            last_cancelled: None,
            phase: ExPhase::Idle,
            active: false,
            request_sent: false,
            ready: false,
            own_marker_sent: false,
            recv_superseded: None,
        }
    }

    /// Zeroize every key the re-key state holds: the exchange secret, the
    /// seam's output buffer, the in-progress transcript and the superseded and
    /// pending key slots.
    ///
    /// The values that stay in their slots are zeroed in place so
    /// `keys_zeroized` can read them; the exchange secret is dropped (its
    /// `Key` is `Zeroizing`) and the seam's buffer is zero-filled and cleared
    /// (CR-01).
    fn fail(&mut self) {
        // Drop (not just overwrite) the exchange secret: `Key` is
        // `Zeroizing`, so assigning `None` zeroes it on drop.
        self.secret = None;
        for byte in self.out.iter_mut() {
            *byte = 0;
        }
        self.out.clear();
        self.transcript = None;
        self.previous_transcript = None;
        self.drain_started_ms = None;
        if let Some(keys) = &mut self.recv_superseded {
            for lane in keys.iter_mut() {
                lane.zeroize();
            }
        }
        for keys in self.pending.iter_mut().flatten() {
            for lane in keys.iter_mut() {
                lane.zeroize();
            }
        }
    }

    /// Whether every key the re-key state holds is zero.
    ///
    /// Covers the exchange secret (absent, not merely overwritten) and every
    /// byte of the seam's output buffer, beside the superseded and pending key
    /// slots (CR-01).
    fn keys_zeroized(&self) -> bool {
        self.secret.is_none()
            && self.out.iter().all(|&byte| byte == 0)
            && self
                .recv_superseded
                .as_ref()
                .is_none_or(|lanes| lanes.iter().all(LaneKeys::is_zeroized))
            && self
                .pending
                .iter()
                .all(|slot| slot.as_ref().is_none_or(|lanes| lanes.iter().all(LaneKeys::is_zeroized)))
    }

    /// Begin an exchange: chain the previous transcript and reset the flags.
    fn start(&mut self, previous: &[u8; 32]) {
        self.transcript = Some(Transcript::chain(previous));
        self.previous_transcript = Some(*previous);
        self.secret = None;
        self.out.clear();
        self.phase = ExPhase::Idle;
        self.active = true;
        self.request_sent = false;
        self.ready = false;
        self.own_marker_sent = false;
        self.drain_started_ms = None;
        self.last_cancelled = None;
    }
}

/// One end of a connection (D-15).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// The client: seals with the `c2s` keys, opens with the `s2c` keys.
    Client,
    /// The server: seals with the `s2c` keys, opens with the `c2s` keys.
    Server,
}

/// The default packet threshold that triggers an in-band re-key (P3, D-19).
pub const REKEY_AFTER_PACKETS: u64 = 1 << 48;

/// The boot switch that lowers the re-key threshold (`mesh_rekey_after=N`).
/// Host tests pass the override explicitly; the kernel parses it from the
/// DTB/Multiboot2 command line before any transport is built.
pub fn parse_rekey_after(cmdline: &str) -> Option<u64> {
    cmdline.split_whitespace().find_map(|token| {
        token
            .strip_prefix("mesh_rekey_after=")
            .and_then(|value| value.parse::<u64>().ok())
            .filter(|value| *value > 0)
    })
}

static REKEY_AFTER_OVERRIDE: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Install the boot switch's threshold.  Called once from the arch
/// prologue; the default stays `REKEY_AFTER_PACKETS`.
pub fn set_rekey_after_from_cmdline(cmdline: &str) {
    if let Some(value) = parse_rekey_after(cmdline) {
        REKEY_AFTER_OVERRIDE.store(value, core::sync::atomic::Ordering::Relaxed);
        crate::println!("mesh: rekey after={value}");
    }
}

fn rekey_after_default() -> u64 {
    let value = REKEY_AFTER_OVERRIDE.load(core::sync::atomic::Ordering::Relaxed);
    if value == 0 { REKEY_AFTER_PACKETS } else { value }
}

/// The default negotiated message unit.
pub const DEFAULT_MSIZE: u32 = 8192;

/// The transport config a boot command line asks for (the host-testable
/// twin of [`set_rekey_after_from_cmdline`]).
pub fn config_for_cmdline(cmdline: &str) -> TransportConfig {
    let mut config = TransportConfig::legacy(DEFAULT_MSIZE);
    if let Some(value) = parse_rekey_after(cmdline) {
        config.rekey_after_packets = value;
    }
    config
}

/// The default milliseconds to wait for a re-key acknowledgement (P3, D-19).
pub const REKEY_ACK_TIMEOUT_MS: u64 = 5_000;

/// The session parameters both ends agree on before the first sealed packet.
#[derive(Clone, Copy, Debug)]
pub struct TransportConfig {
    /// The negotiated maximum message unit (msize).
    pub msize: u32,
    /// Send this many packets before starting an in-band re-key.
    pub rekey_after_packets: u64,
    /// How long to wait for a re-key acknowledgement, in milliseconds.
    pub rekey_ack_timeout_ms: u64,
    /// Whether Metadata and BulkPage use the 64-packet datagram window
    /// (RFC §4.4).  Control stays ReliableOrdered in either mode.
    pub datagram_mesh: bool,
    /// The negotiated feature mask.  Zero is the legacy-compatible default.
    pub features: FeatureMask,
    /// Per-direction retained sealed-frame byte budget.
    pub max_retained_bytes: usize,
    /// Coalescing delay for standalone ACKs, clamped to 1..=10 ms.
    pub ack_delay_ms: u64,
}

impl TransportConfig {
    /// Explicit session parameters at `msize` with datagram semantics named.
    pub fn new(msize: u32, datagram_mesh: bool) -> TransportConfig {
        TransportConfig {
            msize,
            datagram_mesh,
            ..TransportConfig::default()
        }
    }

    /// Reliable-ordered session parameters at `msize`.
    pub fn legacy(msize: u32) -> TransportConfig {
        TransportConfig::new(msize, false)
    }

    /// Datagram-window Metadata/BulkPage session parameters at `msize`.
    pub fn datagram(msize: u32) -> TransportConfig {
        TransportConfig::new(msize, true)
    }

    /// Validate the P1 reliability configuration against the locked ceilings.
    pub fn validate(&self) -> core::result::Result<(), &'static str> {
        if self.max_retained_bytes > MAX_RETAINED_BYTES_CEILING {
            return Err("chan: retained byte ceiling exceeds 48 * 32 KiB");
        }
        if !(crate::clock::ACK_DELAY_MIN_MS..=crate::clock::ACK_DELAY_MAX_MS)
            .contains(&self.ack_delay_ms)
        {
            return Err("chan: ACK delay outside 1..=10 ms");
        }
        if !crate::features::prerequisites_satisfied(self.features) {
            return Err("chan: feature mask violates dependency prerequisites");
        }
        if self.features & FEAT_MULTIPATH != 0 && !self.datagram_mesh {
            return Err("chan: multipath requires explicit datagram transport");
        }
        Ok(())
    }
}

impl Default for TransportConfig {
    fn default() -> TransportConfig {
        TransportConfig {
            msize: DEFAULT_MSIZE,
            rekey_after_packets: rekey_after_default(),
            rekey_ack_timeout_ms: REKEY_ACK_TIMEOUT_MS,
            datagram_mesh: false,
            features: 0,
            max_retained_bytes: super::reliability::DEFAULT_MAX_RETAINED_BYTES,
            ack_delay_ms: crate::clock::ACK_DELAY_MS,
        }
    }
}

/// One step of the session exchange seam (D-16).
pub enum ExchangeStep {
    /// The exchange is not finished; the peer must supply more bytes.
    Continue,
    /// The exchange finished and produced the 32-byte session secret.
    Done(Key),
}

/// The seam that hands the transport its 32-byte session secret (D-16).
///
/// The provider authenticates the peer and supplies key material. The
/// transport binds it to the transcript; fixed secrets are test fixtures.
pub trait SessionExchange {
    /// Consume the peer's opaque exchange bytes, append this end's reply to
    /// `out`, and report whether the exchange finished.
    fn step(&mut self, incoming: &[u8], out: &mut Vec<u8>) -> crate::Result<ExchangeStep>;
}

/// The connection closed: a failed receive, or an orderly teardown.
///
/// The type carries no packet bytes, no plaintext and no key-derived value
/// (WIRE-03 prohibition).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closed;

/// Why a checked seal failed.  `Backpressure` is retryable and leaves the
/// session open; `Closed` means the direction/session was closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SealError {
    /// The session or direction is closed.
    Closed,
    /// The sequence window or retained-byte ceiling is currently exhausted.
    Backpressure,
}

/// Why a packet emitted by `poll_timers_detailed` was generated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimerPacketKind {
    /// A retained BulkPage frame passed its retransmission deadline.
    TimeoutRetransmit,
    /// A NACK named a retained BulkPage frame for immediate retransmission.
    NackRetransmit,
    /// A coalesced standalone Metadata ACK/NACK.
    StandaloneAck,
}

/// One inner packet emitted by the P1 reliability timers, tagged with its
/// reason so route-aware adapters can distinguish timeouts from NACKs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimerPacket {
    /// Why the packet was generated.
    pub kind: TimerPacketKind,
    /// The exact inner packet bytes.
    pub packet: Vec<u8>,
}

/// The mutable sending side one direction owns: the direction's keys and the
/// next sequence number (D-21).
struct SendState {
    keys: [LaneKeys; MeshLane::COUNT],
    seq: [u64; MeshLane::COUNT],
    closed: bool,
    /// The old lanes of this direction after a cutover; `Held` until the ack,
    /// then zeroized, or zeroized at once if this end is the receiver side.
    superseded: Option<[LaneKeys; MeshLane::COUNT]>,
    /// The re-key ack deadline, in the caller's `now` milliseconds (D-20, F4).
    deadline: Option<u64>,
    /// The generation of the keys currently installed for sending.
    generation: u32,
    /// The direction this send half belongs to.
    direction: Direction,
    /// Negotiated features (P1 gates reliable retention).
    features: FeatureMask,
    /// Rekey drain pauses new BulkPage sends in this direction.
    bulk_paused: bool,
    /// Exact sealed BulkPage retention and ACK/timer state.
    reliable: RetainedStore,
    /// Connection telemetry shared with [`Session`].
    telemetry: Arc<RateAccumulatorRing>,
}

impl SendState {
    /// Zeroize this direction's keys (and any superseded slot), reset the
    /// counter and close.
    fn fail(&mut self) {
        for lane in self.keys.iter_mut() {
            lane.zeroize();
        }
        if let Some(keys) = &mut self.superseded {
            for lane in keys.iter_mut() {
                lane.zeroize();
            }
        }
        self.seq = [0; MeshLane::COUNT];
        self.deadline = None;
        let cleared = self.reliable.clear_all();
        self.telemetry.retire_inflight(cleared);
        self.bulk_paused = false;
        self.closed = true;
    }

    /// Whether this direction's lanes and any superseded slot are zero.
    fn is_zeroized(&self) -> bool {
        self.keys.iter().all(LaneKeys::is_zeroized)
            && self
                .superseded
                .as_ref()
                .is_none_or(|lanes| lanes.iter().all(LaneKeys::is_zeroized))
    }
}

/// The sending half of a connection: sealing and writing happen under one
/// per-direction lock, so packets leave in counter order (D-21, WIRE-04).
///
/// The lock is held across the seal, the write and the counter advance, so two
/// callers sharing one `SendHalf` cannot put packets on the wire out of
/// sequence.  [`Session::seal`] takes the same lock for single-owner use.
pub struct SendHalf {
    msize: u32,
    authenticated: bool,
    state: Lock<SendState>,
}

impl SendHalf {
    /// Seal one message and write the whole packet through `io`, all under the
    /// one per-direction lock (D-21).
    ///
    /// A closed session writes nothing and returns [`Closed`].  A write that
    /// does not land whole closes the direction: a sequence number consumed by
    /// a packet the peer never saw would desynchronise the stream.  When a
    /// re-key acknowledgement deadline is outstanding and `now` has reached
    /// it, this closes the direction without writing; like [`Session::poll`],
    /// a deadline only fires when something calls in (F4, WR-02).
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &self,
        io: &mut dyn crate::devmnt::MntIo,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<(), Closed> {
        self.send_lane_checked(
            io,
            MeshLane::Control,
            typ,
            tag,
            fid_handle,
            exts,
            body,
            now,
        )
        .map_err(|_| Closed)
    }

    /// Seal, write and advance one message on an explicit lane under the one
    /// per-direction lock.  BulkPage frames with `FEAT_SACK_NACK` retain their
    /// exact sealed bytes and apply sequence/byte backpressure.
    #[allow(clippy::too_many_arguments)]
    pub fn send_lane_checked(
        &self,
        io: &mut dyn crate::devmnt::MntIo,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<(), SealError> {
        if !self.authenticated {
            return Err(SealError::Closed);
        }
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.closed {
            return Err(SealError::Closed);
        }
        if state
            .deadline
            .is_some_and(|deadline| crate::clock::expired(now, deadline))
        {
            state.fail();
            return Err(SealError::Closed);
        }
        let packet = seal_locked(
            &mut state,
            self.msize,
            lane,
            typ,
            tag,
            fid_handle,
            exts,
            body,
            None,
            now,
        )?;
        match io.write_msg(&packet) {
            Ok(written) if written as usize == packet.len() => Ok(()),
            _ => {
                state.fail();
                Err(SealError::Closed)
            }
        }
    }

    /// Seal one message into a `Vec`, used for internal Control/exchange
    /// traffic where no retention applies.
    #[allow(clippy::too_many_arguments)]
    fn seal_single(
        &self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        packed: Option<(Layout, Vec<u8>)>,
    ) -> core::result::Result<Vec<u8>, Closed> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        seal_locked(
            &mut state,
            self.msize,
            lane,
            typ,
            tag,
            fid_handle,
            exts,
            body,
            packed,
            0,
        )
        .map_err(|_| Closed)
    }

    /// Seal one message into a `Vec` with the full P1 reliability path.
    #[allow(clippy::too_many_arguments)]
    fn seal_single_reliable(
        &self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        packed: Option<(Layout, Vec<u8>)>,
        now: u64,
    ) -> core::result::Result<Vec<u8>, SealError> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if state.closed {
            return Err(SealError::Closed);
        }
        if state
            .deadline
            .is_some_and(|deadline| crate::clock::expired(now, deadline))
        {
            state.fail();
            return Err(SealError::Closed);
        }
        seal_locked(
            &mut state,
            self.msize,
            lane,
            typ,
            tag,
            fid_handle,
            exts,
            body,
            packed,
            now,
        )
    }

    fn set_features(&self, features: FeatureMask) {
        let node = LockNode::new();
        self.state.lock(&node).features = features;
    }

    fn set_bulk_paused(&self, paused: bool) {
        let node = LockNode::new();
        self.state.lock(&node).bulk_paused = paused;
    }

    fn generation(&self) -> u32 {
        let node = LockNode::new();
        self.state.lock(&node).generation
    }

    fn reliable_max_bytes(&self) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).reliable.max_bytes()
    }

    fn retained_len(&self) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).reliable.len()
    }

    fn retained_bytes(&self) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).reliable.retained_bytes()
    }

    fn retained_len_for(&self, scope: AckScope) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).reliable.retained_len_for(scope)
    }

    fn retained_seqs(&self, scope: AckScope) -> Vec<u64> {
        let node = LockNode::new();
        self.state.lock(&node).reliable.retained_seqs(scope)
    }

    fn retained_packet(&self, seq: u64) -> Option<Vec<u8>> {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        let identity =
            TransportIdentity::bulk(state.direction, state.generation, seq).ok()?;
        state.reliable.retained_packet(identity).map(|packet| packet.to_vec())
    }

    fn clear_reliability_scope(&self, scope: AckScope) -> usize {
        let node = LockNode::new();
        self.state.lock(&node).reliable.clear_scope(scope)
    }

    fn apply_ack(
        &self,
        scope: AckScope,
        ack: super::tlv::SackNack,
        now: u64,
    ) -> core::result::Result<super::reliability::AckApply, ReliabilityError> {
        let node = LockNode::new();
        self.state.lock(&node).reliable.apply_ack(scope, ack, now)
    }

    fn nack_retransmit(&self, identity: TransportIdentity, now: u64) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.state.lock(&node).reliable.nack_retransmit(identity, now)
    }

    fn take_due_retransmissions(&self, now: u64) -> Vec<Vec<u8>> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        state
            .reliable
            .due_retransmissions(now)
            .into_iter()
            .map(|(_, packet)| packet)
            .collect()
    }

    fn can_resume_generation(&self) -> bool {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        state.seq.iter().all(|seq| *seq != SEQ_HARD_LIMIT && seq.checked_add(1).is_some())
    }

    fn reliability_base_rto(&self) -> u64 {
        let node = LockNode::new();
        self.state.lock(&node).reliable.base_rto_ms()
    }

    /// The marker send, the key switch and the counter reset in one lock scope
    /// (D-20, D-21, acceptance criteria).
    ///
    /// Seals the marker as the last packet under the old keys, moves those
    /// keys into the superseded slot (`Held`), installs `new_keys`, resets the
    /// counter to 0 and stores the acknowledgement deadline.
    fn marker_and_switch(
        &self,
        typ: u8,
        tag: u16,
        body: &[u8],
        new_keys: [LaneKeys; MeshLane::COUNT],
        deadline: u64,
    ) -> core::result::Result<Vec<u8>, Closed> {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        let old_scope = AckScope::bulk(state.direction, state.generation);
        if state.features & FEAT_SACK_NACK != 0
            && !state.reliable.generation_is_drained(old_scope)
        {
            state.fail();
            return Err(Closed);
        }
        let control = MeshLane::Control as usize;
        let seq = state.seq[control];
        let packet = seal_into(
            &mut state,
            self.msize,
            control,
            seq,
            typ,
            tag,
            [0u8; 8],
            &Exts::default(),
            body,
            None,
        )?;
        if seq.checked_add(1).is_none() {
            state.fail();
            return Err(Closed);
        }
        let old = core::mem::replace(&mut state.keys, new_keys);
        state.superseded = Some(old);
        state.seq = [0; MeshLane::COUNT];
        state.deadline = Some(deadline);
        state.generation = state.generation.saturating_add(1);
        let cleared = state.reliable.clear_scope(old_scope);
        state.telemetry.retire_inflight(cleared);
        state.bulk_paused = false;
        Ok(packet)
    }

    /// Whether the send counter has reached `threshold`.
    fn seq_reached(&self, threshold: u64) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).seq.iter().any(|seq| *seq >= threshold)
    }

    /// The state of this direction's superseded key slot.
    fn superseded_state(&self) -> Superseded {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        match &state.superseded {
            None => Superseded::None,
            Some(keys) if keys.iter().all(LaneKeys::is_zeroized) => Superseded::Zeroized,
            Some(_) => Superseded::Held,
        }
    }

    /// Verify a re-key confirm under this direction's current (new) MAC key.
    fn verify_confirm(&self, generation: u32, confirm: &[u8; 32]) -> bool {
        let node = LockNode::new();
        let state = self.state.lock(&node);
        state.keys[MeshLane::Control as usize]
            .verify_rekey_confirm(generation, confirm)
            .is_ok()
    }

    /// Zeroize the superseded slot after a valid acknowledgement (D-20 step 3).
    fn zeroize_superseded(&self) {
        let node = LockNode::new();
        let mut state = self.state.lock(&node);
        if let Some(keys) = &mut state.superseded {
            for lane in keys.iter_mut() {
                lane.zeroize();
            }
        }
    }

    /// The stored acknowledgement deadline, if a marker is outstanding.
    fn deadline(&self) -> Option<u64> {
        let node = LockNode::new();
        self.state.lock(&node).deadline
    }

    /// Clear the acknowledgement deadline after a valid acknowledgement.
    fn clear_deadline(&self) {
        let node = LockNode::new();
        self.state.lock(&node).deadline = None;
    }

    /// Whether `now` has reached the stored acknowledgement deadline (F4).
    fn deadline_passed(&self, now: u64) -> bool {
        self.deadline()
            .is_some_and(|deadline| crate::clock::expired(now, deadline))
    }

    /// Set the send counter, for the hidden host counter-limit constructor only.
    fn set_seq(&self, seq: u64) {
        let node = LockNode::new();
        self.state.lock(&node).seq = [seq; MeshLane::COUNT];
    }

    /// Zeroize the sending keys and close this direction.
    fn fail(&self) {
        let node = LockNode::new();
        self.state.lock(&node).fail();
    }

    /// Whether this direction has closed.
    fn is_closed(&self) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).closed
    }

    /// Whether this direction's keys are zero.
    fn keys_zeroized(&self) -> bool {
        let node = LockNode::new();
        self.state.lock(&node).is_zeroized()
    }
}

/// Exact sealed packet length preflight matching [`seal_into`].
fn sealed_packet_size(
    msize: u32,
    exts: &Exts<'_>,
    body: &[u8],
    packed: Option<&(Layout, Vec<u8>)>,
) -> core::result::Result<usize, Closed> {
    if exts.bulk_layout.is_some() {
        return Err(Closed);
    }
    let mut exts = *exts;
    exts.bulk_layout = packed.map(|(layout, _)| *layout);
    let tlv_len = exts.encoded_len();
    u16::try_from(tlv_len).map_err(|_| Closed)?;
    let wire_len = match packed {
        Some((layout, _)) => body
            .len()
            .checked_sub(layout.logical_len())
            .and_then(|n| n.checked_add(layout.stored_len()))
            .ok_or(Closed)?,
        None => body.len(),
    };
    packet_len(tlv_len, wire_len, msize)
        .map(|size| size as usize)
        .map_err(|_| Closed)
}

/// Seal one packet under the send lock, applying the P1 sequence-window and
/// retained-byte backpressure rules before sealing, and retaining the exact
/// sealed inner packet for BulkPage frames when `FEAT_SACK_NACK` is active.
#[allow(clippy::too_many_arguments)]
fn seal_locked(
    state: &mut SendState,
    msize: u32,
    lane: MeshLane,
    typ: u8,
    tag: u16,
    fid_handle: [u8; 8],
    exts: &Exts<'_>,
    body: &[u8],
    packed: Option<(Layout, Vec<u8>)>,
    now: u64,
) -> core::result::Result<Vec<u8>, SealError> {
    if state.closed {
        return Err(SealError::Closed);
    }
    let lane_idx = lane as usize;
    if lane == MeshLane::BulkPage && state.features & FEAT_SACK_NACK != 0 {
        if state.bulk_paused {
            return Err(SealError::Backpressure);
        }
        let seq = state.seq[lane_idx];
        let size = match sealed_packet_size(msize, exts, body, packed.as_ref()) {
            Ok(size) => size,
            Err(_) => {
                state.fail();
                return Err(SealError::Closed);
            }
        };
        let scope = AckScope::bulk(state.direction, state.generation);
        match state.reliable.can_assign(scope, seq, size) {
            Ok(()) => {}
            Err(ReliabilityError::SequenceExhausted) => {
                state.fail();
                return Err(SealError::Closed);
            }
            Err(_) => return Err(SealError::Backpressure),
        }
        let packet = match seal_into(
            state,
            msize,
            lane_idx,
            seq,
            typ,
            tag,
            fid_handle,
            exts,
            body,
            packed,
        ) {
            Ok(packet) => packet,
            Err(_) => return Err(SealError::Closed),
        };
        if packet.len() != size {
            state.fail();
            return Err(SealError::Closed);
        }
        let Ok(identity) = TransportIdentity::bulk(state.direction, state.generation, seq) else {
            state.fail();
            return Err(SealError::Closed);
        };
        if state.reliable.retain(identity, packet.clone(), now).is_err() {
            state.fail();
            return Err(SealError::Closed);
        }
        let Some(next) = seq.checked_add(1) else {
            state.fail();
            return Err(SealError::Closed);
        };
        state.seq[lane_idx] = next;
        return Ok(packet);
    }
    let seq = state.seq[lane_idx];
    let packet = seal_into(
        state,
        msize,
        lane_idx,
        seq,
        typ,
        tag,
        fid_handle,
        exts,
        body,
        packed,
    )
    .map_err(|_| SealError::Closed)?;
    let Some(next) = seq.checked_add(1) else {
        state.fail();
        return Err(SealError::Closed);
    };
    state.seq[lane_idx] = next;
    Ok(packet)
}

/// Seal one packet into a fresh `Vec`, writing the fields at their pinned
/// offsets (D-06, D-07, P5).
///
/// `seq` is the sequence number the caller chose; the caller advances its own
/// counter under the same lock.  Every failure zeroizes the direction's keys
/// and closes it.
#[allow(clippy::too_many_arguments)]
fn seal_into(
    state: &mut SendState,
    msize: u32,
    lane_idx: usize,
    seq: u64,
    typ: u8,
    tag: u16,
    fid_handle: [u8; 8],
    exts: &Exts<'_>,
    body: &[u8],
    packed: Option<(Layout, Vec<u8>)>,
) -> core::result::Result<Vec<u8>, Closed> {
    if state.closed {
        return Err(Closed);
    }
    // The sender never sends sequence `u64::MAX`; with no new keys installed
    // it closes rather than wrap (P3, D-19).
    if seq == SEQ_HARD_LIMIT {
        state.fail();
        return Err(Closed);
    }
    // Only the transport can derive a layout; callers supply logical bytes.
    if exts.bulk_layout.is_some() {
        state.fail();
        return Err(Closed);
    }
    let mut exts = *exts;
    exts.bulk_layout = packed.as_ref().map(|(layout, _)| *layout);
    let tlv_len = exts.encoded_len();
    let Ok(ext_len) = u16::try_from(tlv_len) else {
        state.fail();
        return Err(Closed);
    };
    let wire_len = exts.bulk_layout.map_or(body.len(), |layout| {
        body.len() - layout.logical_len() + layout.stored_len()
    });
    let Ok(size) = packet_len(tlv_len, wire_len, msize) else {
        state.fail();
        return Err(Closed);
    };
    let size = size as usize;
    let has_payload = !body.is_empty();
    let page_aligned = has_payload && msg::page_aligned(typ, body, &exts);
    let mut flags = 0u8;
    if has_payload {
        flags |= wire::FrameFlags::HAS_PAYLOAD;
    }
    if page_aligned {
        flags |= wire::FrameFlags::PAGE_ALIGNED;
    }
    if exts.soft_mount {
        flags |= wire::FrameFlags::SOFT_MOUNT;
    }
    let header = Header {
        size: size as u32,
        typ,
        tag,
        flags,
        fid_handle,
        seq,
        ext_mask: exts.mask(),
        ext_len,
    };
    let hdr_end = HEADER_LEN + tlv_len;
    let ct_start = hdr_end + HEADER_MAC_LEN;
    let ct_end = ct_start + wire_len;
    let mut packet = alloc::vec![0u8; size];
    let mut encoded = [0u8; HEADER_LEN];
    header.encode(&mut encoded);
    packet[..HEADER_LEN].copy_from_slice(&encoded);
    let mut tlv_bytes = Vec::with_capacity(tlv_len);
    tlv::encode(&exts, &mut tlv_bytes);
    packet[HEADER_LEN..hdr_end].copy_from_slice(&tlv_bytes);
    let header_mac = state.keys[lane_idx].header_mac(&packet[..hdr_end]);
    packet[hdr_end..ct_start].copy_from_slice(&header_mac);
    let ciphertext = &mut packet[ct_start..ct_end];
    let keys = &state.keys[lane_idx];
    let sealed = if let Some((layout, stored)) = packed {
        let prefix = body.len() - layout.logical_len();
        ciphertext[..prefix].copy_from_slice(&body[..prefix]);
        ciphertext[prefix..].copy_from_slice(&stored);
        sparse::crypt(keys, seq, layout, ciphertext)
    } else {
        ciphertext.copy_from_slice(body);
        crypt_body(keys, seq, typ, ciphertext)
    };
    if sealed.is_err() {
        state.fail();
        return Err(Closed);
    }
    if has_payload {
        let payload_mac = state.keys[lane_idx].payload_mac(&packet[..ct_end]);
        packet[ct_end..size].copy_from_slice(&payload_mac);
    }
    Ok(packet)
}

/// Collects the plain-framed handshake messages and finishes into a [`Session`]
/// (D-17).
pub struct Handshake {
    role: Role,
    config: TransportConfig,
    transcript: Transcript,
    seen_auth: bool,
    seen_rauth: bool,
}

impl Handshake {
    /// Start a handshake for one end of a connection.
    pub fn new(role: Role, config: TransportConfig) -> Handshake {
        Handshake {
            role,
            config,
            transcript: Transcript::new(),
            seen_auth: false,
            seen_rauth: false,
        }
    }

    /// Absorb one whole plain-framed message, sent or received, in wire order.
    ///
    /// The type byte sits at offset 4 of the 9P2000 frame; `Tauth` and `Rauth`
    /// are what mark the exchange as authenticated, so a session that never
    /// saw them refuses to seal or open (D-16, D-17).
    pub fn absorb_plain(&mut self, message: &[u8]) {
        self.transcript.absorb(message);
        if let Some(&typ) = message.get(4) {
            match typ {
                wire::TAUTH => self.seen_auth = true,
                wire::RAUTH => self.seen_rauth = true,
                _ => {}
            }
        }
    }

    pub(crate) fn limit_msize(&mut self, answer: u32) {
        self.config.msize = self.config.msize.min(answer);
    }

    /// Dependency-closed features that remain valid for this handshake's
    /// transport semantics; multipath without explicit datagram selection is
    /// refused.
    pub fn validated_features(&self) -> core::result::Result<FeatureMask, &'static str> {
        let features = crate::features::dependency_closure(self.config.features);
        if features & FEAT_MULTIPATH != 0 && !self.config.datagram_mesh {
            return Err("chan: multipath requires explicit datagram transport");
        }
        Ok(features)
    }

    /// Derive the session keys and hand back the ready [`Session`].
    ///
    /// The transcript hash is the HKDF salt, the secret is the input keying
    /// material, and generation 0 is the initial generation (P2).
    ///
    /// A session whose features include multipath without explicit datagram
    /// transport is stripped and closed rather than claim reliable-ordered TCP
    /// multipath; callers that need an error use [`Self::finish_checked`].
    pub fn finish(&mut self, secret: Key) -> Session {
        let mut features = crate::features::dependency_closure(self.config.features);
        let multipath_without_datagram =
            features & FEAT_MULTIPATH != 0 && !self.config.datagram_mesh;
        if multipath_without_datagram {
            features &= !FEAT_MULTIPATH;
        }
        self.config.features = features;
        let mut session = self.finish_validated(secret);
        if multipath_without_datagram {
            session.authenticated = false;
            session.teardown();
        }
        session
    }

    /// Checked session construction: refuse multipath unless explicit
    /// datagram transport was selected.
    pub fn finish_checked(
        &mut self,
        secret: Key,
    ) -> core::result::Result<Session, &'static str> {
        let features = self.validated_features()?;
        self.config.features = features;
        Ok(self.finish_validated(secret))
    }

    fn finish_validated(&mut self, secret: Key) -> Session {
        self.config.max_retained_bytes =
            self.config.max_retained_bytes.min(MAX_RETAINED_BYTES_CEILING);
        let transcript = self.transcript.hash();
        let lanes = lane::derive_lanes(&secret, &transcript, 0);
        let authenticated = self.seen_auth && self.seen_rauth;
        let (send_keys, recv_keys) = match self.role {
            Role::Client => (lanes.c2s, lanes.s2c),
            Role::Server => (lanes.s2c, lanes.c2s),
        };
        let semantics = if self.config.datagram_mesh {
            [
                TransportSemantics::ReliableOrdered,
                TransportSemantics::DatagramSlidingWindow,
                TransportSemantics::DatagramSlidingWindow,
            ]
        } else {
            [TransportSemantics::ReliableOrdered; MeshLane::COUNT]
        };
        let send_direction = send_direction_of(self.role);
        let telemetry = Arc::new(RateAccumulatorRing::new());
        let send = SendHalf {
            msize: self.config.msize,
            authenticated,
            state: Lock::new(
                "chan-send",
                SendState {
                    keys: send_keys,
                    seq: [0; MeshLane::COUNT],
                    closed: false,
                    superseded: None,
                    deadline: None,
                    generation: 0,
                    direction: send_direction,
                    features: self.config.features,
                    bulk_paused: false,
                    reliable: RetainedStore::clamped(self.config.max_retained_bytes),
                    telemetry: Arc::clone(&telemetry),
                },
            ),
        };
        Session {
            config: self.config,
            bulk: sparse::Mode::Off,
            generation: 0,
            transcript,
            send_direction,
            send,
            recv_keys,
            recv_window: [ReplayWindow::new(); MeshLane::COUNT],
            semantics,
            authenticated,
            rekey: Rekey::new(),
            recv_reliable: ReliableReceiver::new(self.config.ack_delay_ms),
            pending_retransmits: Vec::new(),
            peer_ack_generation: 0,
            telemetry,
        }
    }

    /// Set the negotiated feature mask before finishing the session.
    pub fn set_features(&mut self, features: FeatureMask) {
        self.config.features = features;
    }

    /// Set the P1 retained-byte budget before finishing the session.
    pub fn set_max_retained_bytes(&mut self, bytes: usize) {
        self.config.max_retained_bytes = bytes;
    }

    /// Set the P1 standalone-ACK delay before finishing the session.
    pub fn set_ack_delay_ms(&mut self, ms: u64) {
        self.config.ack_delay_ms = ms;
    }

    /// Finish the handshake with a chosen send counter.
    ///
    /// Exists for the host counter-limit test only (D-17): no production path
    /// may start a session at a non-zero sequence number, and
    /// [`TransportConfig`] has no field for one.  Do not call this from kernel
    /// code.  [`Handshake::finish`] is unchanged and always starts at 0.
    #[doc(hidden)]
    pub fn finish_with_send_seq(&mut self, secret: Key, send_seq: u64) -> Session {
        let session = self.finish(secret);
        session.send.set_seq(send_seq);
        session
    }
}

/// The agreed `9P2000.aead` session `devmnt` hands to the engine (WIRE-12, D-23).
///
/// Carries the two io halves out of the plain negotiation, the negotiated
/// msize and the exact `Tversion` and `Rversion` bytes, so the engine's
/// handshake transcript starts from the same cleartext bytes both ends saw
/// (D-17).
pub struct Handoff {
    /// The read half of the connection.
    pub io_r: alloc::boxed::Box<dyn crate::devmnt::MntIo>,
    /// The write half of the connection.
    pub io_w: alloc::boxed::Box<dyn crate::devmnt::MntIo>,
    /// The msize the server agreed to.
    pub msize: u32,
    /// The exact `Tversion` message this end sent, whole.
    pub tversion: Vec<u8>,
    /// The exact `Rversion` reply this end received, whole.
    pub rversion: Vec<u8>,
}

impl Handoff {
    /// Start the engine's handshake from the agreed negotiation (D-17).
    ///
    /// The exact `Tversion` and `Rversion` bytes are absorbed first, in wire
    /// order, so the transcript covers the same cleartext prefix both ends
    /// saw; the negotiated msize becomes the session's packet bound.  The rest
    /// of the plain handshake (`Tauth` / `Rauth` and the afid exchange) is
    /// absorbed by the caller through [`Handshake::absorb_plain`] before
    /// [`Handshake::finish`].
    pub fn into_handshake(
        self,
        role: Role,
        mut config: TransportConfig,
    ) -> (
        Handshake,
        alloc::boxed::Box<dyn crate::devmnt::MntIo>,
        alloc::boxed::Box<dyn crate::devmnt::MntIo>,
    ) {
        config.msize = self.msize;
        let mut handshake = Handshake::new(role, config);
        handshake.absorb_plain(&self.tversion);
        handshake.absorb_plain(&self.rversion);
        (handshake, self.io_r, self.io_w)
    }
}

/// The result of Stage 1: a header whose Header MAC, window check and TLVs
/// verified, with the payload's offset and length bounded from `Size`.
pub struct StagedHeader<'a> {
    /// The authenticated header.
    pub header: Header,
    /// The parsed (and borrowed) extension values.
    pub extensions: Exts<'a>,
    /// The ciphertext body's offset in the packet.
    pub body_offset: usize,
    /// The ciphertext body's length.
    pub body_len: usize,
}

/// A single authenticated BulkPage Rread, with only its count decrypted.
pub struct VerifiedPage {
    pub(crate) header: Header,
    pub(crate) generation: u32,
    pub(crate) count: u32,
}

/// One end of an established connection (D-15).
pub struct Session {
    config: TransportConfig,
    bulk: sparse::Mode,
    /// The current derivation generation (P2, D-18).
    generation: u32,
    /// The current generation's transcript hash; a re-key chains from it.
    transcript: [u8; 32],
    /// The direction this end seals in.
    send_direction: Direction,
    /// The sending direction: its keys, sequence counter and closed state,
    /// behind one lock so concurrent senders stay in counter order (D-21).
    send: SendHalf,
    /// The receiving direction's lanes; the receive side is single-reader.
    recv_keys: [LaneKeys; MeshLane::COUNT],
    /// Per-lane anti-replay windows.
    recv_window: [ReplayWindow; MeshLane::COUNT],
    /// Per-lane transport semantics (Control is always ReliableOrdered).
    semantics: [TransportSemantics; MeshLane::COUNT],
    /// Whether `Tauth` and `Rauth` were both absorbed (D-16, D-17).
    authenticated: bool,
    /// The re-key state: pending keys, the running exchange and the received
    /// direction's superseded slot (D-18 to D-20).
    rekey: Rekey,
    /// P1 receiver-side ACK/NACK tracker, coalescing timers and rate limits.
    recv_reliable: ReliableReceiver,
    /// Immediate NACK-triggered retransmissions waiting for the next poll.
    pending_retransmits: Vec<Vec<u8>>,
    /// The newest send generation the peer confirmed accepting our marker for;
    /// old-generation ACK information cannot apply past this point.
    peer_ack_generation: u32,
    /// Bounded authenticated connection telemetry ring (M3.1).
    telemetry: Arc<RateAccumulatorRing>,
}

impl Session {
    /// Enable WC-5 only for a matched peer, after authentication and before use.
    pub fn enable_sparse_bulk(&mut self) {
        self.bulk = sparse::Mode::Sparse;
    }

    /// WC-5 + WC-6. The caller must dedicate this matched session to one
    /// principal's non-sensitive streams; never opt in a pooled connection.
    pub fn enable_lz4_bulk_for_non_sensitive_single_principal(&mut self) -> Result<(), ds::bulk::Error> {
        self.bulk = sparse::Mode::Lz4(ds::bulk::lz4::Scratch::new()?);
        Ok(())
    }

    pub(crate) fn sparse_bulk_enabled(&self) -> bool {
        !matches!(self.bulk, sparse::Mode::Off)
    }

    pub(crate) fn disable_lz4_bulk(&mut self) {
        if matches!(self.bulk, sparse::Mode::Lz4(_)) {
            self.bulk = sparse::Mode::Sparse;
        }
    }

    /// The negotiated frame bound.
    pub fn msize(&self) -> u32 {
        self.config.msize
    }

    /// Whether this session selected explicit datagram semantics.
    pub fn datagram_mesh(&self) -> bool {
        self.config.datagram_mesh
    }

    /// The sending half, shareable across threads: every `send` seals, writes
    /// and advances under the one per-direction lock (D-21).
    pub fn send_half(&self) -> &SendHalf {
        &self.send
    }

    /// The negotiated feature mask.
    pub fn features(&self) -> FeatureMask {
        self.config.features
    }

    /// Whether both `Tauth` and `Rauth` were absorbed by this session.
    pub fn is_authenticated(&self) -> bool {
        self.authenticated
    }

    /// Install the negotiated feature mask (from `Tversion`/`Rversion` or
    /// handshake policy).  Default remains zero for legacy sessions.
    ///
    /// Multipath is never installed on a reliable-ordered session; callers
    /// that need an explicit refusal use [`Self::set_features_checked`].
    pub fn set_features(&mut self, features: FeatureMask) {
        let mut features = crate::features::dependency_closure(features);
        if features & FEAT_MULTIPATH != 0 && !self.config.datagram_mesh {
            features &= !FEAT_MULTIPATH;
        }
        self.install_features(features);
    }

    /// Checked feature installation: refuse multipath unless this session
    /// selected explicit datagram transport.
    pub fn set_features_checked(
        &mut self,
        features: FeatureMask,
    ) -> core::result::Result<FeatureMask, &'static str> {
        let features = crate::features::dependency_closure(features);
        if features & FEAT_MULTIPATH != 0 && !self.config.datagram_mesh {
            return Err("chan: multipath requires explicit datagram transport");
        }
        self.install_features(features);
        Ok(features)
    }

    fn install_features(&mut self, features: FeatureMask) {
        self.config.features = features;
        self.send.set_features(features);
    }

    /// The configured retained-byte ceiling for this session direction.
    pub fn max_retained_bytes(&self) -> usize {
        self.send.reliable_max_bytes()
    }

    /// The effective standalone ACK delay in milliseconds.
    pub fn ack_delay_ms(&self) -> u64 {
        self.recv_reliable.ack_delay_ms()
    }

    /// Snapshot authenticated connection telemetry at `now_ms`.
    pub fn telemetry_snapshot(&self, now_ms: u64) -> RateRingSnapshot {
        self.telemetry.snapshot(now_ms)
    }

    /// Shared authenticated connection telemetry ring.
    pub fn telemetry_ring(&self) -> Arc<RateAccumulatorRing> {
        Arc::clone(&self.telemetry)
    }

    /// Record one authenticated deadline/loss drop at `now_ms`.
    pub fn record_authenticated_drop(&self, now_ms: u64) {
        self.telemetry.record_auth_drop(now_ms);
    }

    /// Record one rejected/unauthenticated frame at `now_ms`.
    pub(crate) fn record_security_reject(&self, now_ms: u64) {
        self.telemetry.record_security_reject(now_ms);
    }

    /// Adjust the standalone ACK delay, clamped to 1..=10 ms.
    pub fn set_ack_delay_ms(&mut self, ms: u64) -> u64 {
        self.recv_reliable.set_ack_delay_ms(ms)
    }

    /// The sequence generation currently used to send.
    pub fn send_generation(&self) -> u32 {
        self.send.generation()
    }

    /// Number of BulkPage frames retained awaiting acknowledgement.
    pub fn retained_len(&self) -> usize {
        self.send.retained_len()
    }

    /// Exact retained sealed bytes currently held.
    pub fn retained_bytes(&self) -> usize {
        self.send.retained_bytes()
    }

    /// Retained BulkPage sequence numbers for the active send direction.
    pub fn retained_seqs(&self) -> Vec<u64> {
        let scope = AckScope::bulk(self.send_direction, self.send_generation());
        self.send.retained_seqs(scope)
    }

    /// A copy of the exact retained sealed inner packet for `seq_nonce`.
    pub fn retained_packet(&self, seq_nonce: u64) -> Option<Vec<u8>> {
        self.send.retained_packet(seq_nonce)
    }

    /// Current RTT-derived base RTO in milliseconds.
    pub fn base_rto_ms(&self) -> u64 {
        self.send.reliability_base_rto()
    }

    /// The receiver's current ACK state snapshot for the active receive
    /// generation.
    pub fn ack_state(&self) -> super::tlv::SackNack {
        self.recv_reliable.snapshot(self.recv_direction(), self.recv_generation())
    }

    /// Seal one Control-lane message.
    pub fn seal(
        &mut self,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, Closed> {
        self.seal_lane(MeshLane::Control, typ, tag, fid_handle, exts, body, now)
    }

    /// Seal one message on `lane`; backpressure maps to `Closed` here without
    /// closing the session, while callers that need to distinguish retryable
    /// backpressure use [`Self::try_seal_lane`].
    #[allow(clippy::too_many_arguments)]
    pub fn seal_lane(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, Closed> {
        self.try_seal_lane(lane, typ, tag, fid_handle, exts, body, now)
            .map_err(|_| Closed)
    }

    /// Seal one message on `lane` with explicit backpressure reporting.
    #[allow(clippy::too_many_arguments)]
    pub fn try_seal_lane(
        &mut self,
        lane: MeshLane,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts<'_>,
        body: &[u8],
        now: u64,
    ) -> core::result::Result<Vec<u8>, SealError> {
        if !self.authenticated {
            return Err(SealError::Closed);
        }
        if self.send.is_closed() {
            self.fail();
            return Err(SealError::Closed);
        }
        if self.send.deadline_passed(now) {
            self.fail();
            return Err(SealError::Closed);
        }
        let features = self.config.features;
        let ack_opcode = matches!(typ, wire::TACK | wire::RACK);
        if ack_opcode {
            if features & FEAT_SACK_NACK == 0
                || lane != MeshLane::Metadata
                || tag != NOTAG
                || fid_handle != [0u8; 8]
                || !body.is_empty()
                || exts.mask() != EXT_SACK_NACK
                || exts.sack_nack.is_none()
            {
                self.fail();
                return Err(SealError::Closed);
            }
        }
        if matches!(typ, wire::TSTREAM | wire::RSTREAM) && exts.cap_token.is_some() {
            self.disable_lz4_bulk();
        }
        let mut send_exts = *exts;
        let mut piggyback_version = None;
        if lane == MeshLane::BulkPage
            && features & FEAT_SACK_NACK != 0
            && send_exts.sack_nack.is_none()
        {
            if let Some((ack, version)) = self
                .recv_reliable
                .peek_piggyback(self.recv_direction(), self.recv_generation())
            {
                send_exts.sack_nack = Some(ack);
                piggyback_version = Some(version);
            }
        }
        let packed = if self.sparse_bulk_enabled() && lane == MeshLane::BulkPage && tag != REKEY_TAG
            && sparse::stream_opcode(self.send_direction) == typ
            && msg::page_aligned(typ, body, &send_exts)
        {
            if packet_len(send_exts.encoded_len(), body.len(), self.msize()).is_err() {
                self.fail();
                return Err(SealError::Closed);
            }
            self.bulk.pack(typ, body)
        } else {
            None
        };
        match self.send.seal_single_reliable(
            lane,
            typ,
            tag,
            fid_handle,
            &send_exts,
            body,
            packed,
            now,
        ) {
            Ok(packet) => {
                if let Some(version) = piggyback_version {
                    self.recv_reliable.commit_piggyback(version);
                }
                let track_inflight =
                    lane == MeshLane::BulkPage && features & FEAT_SACK_NACK != 0;
                self.telemetry.record_tx(now, packet.len(), track_inflight);
                Ok(packet)
            }
            Err(SealError::Backpressure) => Err(SealError::Backpressure),
            Err(SealError::Closed) => {
                self.fail();
                Err(SealError::Closed)
            }
        }
    }

    /// Check reliability timers at `now`: immediate NACK retransmissions,
    /// timed-out exact retransmissions, and coalesced standalone ACKs/NACKs on
    /// Metadata.  Returned packets are the exact inner packets to write (the
    /// outer route shim may be added by the caller).
    pub fn poll_timers(&mut self, now: u64) -> core::result::Result<Vec<Vec<u8>>, Closed> {
        Ok(self
            .poll_timers_detailed(now)?
            .into_iter()
            .map(|timer| timer.packet)
            .collect())
    }

    /// [`Self::poll_timers`] with each emitted packet tagged by its reason so
    /// route health/failover can treat a timeout differently from a NACK.
    pub fn poll_timers_detailed(&mut self, now: u64) -> core::result::Result<Vec<TimerPacket>, Closed> {
        if !self.authenticated {
            return Err(Closed);
        }
        if self.send.is_closed() {
            self.fail();
            return Err(Closed);
        }
        if self.deadline_expired(now) {
            self.fail();
            return Err(Closed);
        }
        let mut packets: Vec<TimerPacket> = Vec::new();
        for packet in core::mem::take(&mut self.pending_retransmits) {
            self.telemetry.record_tx(now, packet.len(), false);
            packets.push(TimerPacket { kind: TimerPacketKind::NackRetransmit, packet });
        }
        if self.config.features & FEAT_SACK_NACK == 0 {
            return Ok(packets);
        }
        let mut due = self.send.take_due_retransmissions(now);
        for packet in due.drain(..) {
            self.telemetry.record_auth_drop(now);
            self.telemetry.record_tx(now, packet.len(), false);
            packets.push(TimerPacket { kind: TimerPacketKind::TimeoutRetransmit, packet });
        }
        let direction = self.recv_direction();
        let generation = self.recv_generation();
        loop {
            let due = self.recv_reliable.due_standalone(direction, generation, now);
            let Some((ack, _nack)) = due else { break };
            let packet = self.seal_standalone_ack(ack)?;
            self.telemetry.record_tx(now, packet.len(), false);
            packets.push(TimerPacket { kind: TimerPacketKind::StandaloneAck, packet });
        }
        Ok(packets)
    }

    /// Alias for [`Self::poll_timers`] for idle-driving callers.
    pub fn poll_reliability(&mut self, now: u64) -> core::result::Result<Vec<Vec<u8>>, Closed> {
        self.poll_timers(now)
    }

    fn seal_standalone_ack(
        &mut self,
        ack: super::tlv::SackNack,
    ) -> core::result::Result<Vec<u8>, Closed> {
        let typ = match self.send_direction {
            Direction::ClientToServer => wire::TACK,
            Direction::ServerToClient => wire::RACK,
        };
        let exts = Exts {
            sack_nack: Some(ack),
            ..Exts::default()
        };
        let packet = self.send.seal_single(
            MeshLane::Metadata,
            typ,
            NOTAG,
            [0u8; 8],
            &exts,
            &[],
            None,
        )?;
        Ok(packet)
    }

    fn apply_incoming_ack(
        &mut self,
        ack: super::tlv::SackNack,
        now: u64,
    ) -> core::result::Result<(), Closed> {
        if self.config.features & FEAT_SACK_NACK == 0 {
            return Ok(());
        }
        let direction = self.send_direction;
        let generation = self.send_generation();
        if generation != self.peer_ack_generation {
            return Ok(());
        }
        let scope = AckScope::bulk(direction, generation);
        match self.send.apply_ack(scope, ack, now) {
            Ok(applied) => {
                self.telemetry.retire_inflight(applied.retired_bytes);
                if let Some(ms) = applied.rtt_sample_ms {
                    let us = ms.saturating_mul(1_000).min(u32::MAX as u64) as u32;
                    self.telemetry.record_rtt_us(now, us);
                }
            }
            Err(_) => {}
        }
        if ack.nack_seq != u64::MAX {
            if let Ok(identity) = TransportIdentity::bulk(direction, generation, ack.nack_seq) {
                if let Some(packet) = self.send.nack_retransmit(identity, now) {
                    self.pending_retransmits.push(packet);
                }
            }
        }
        Ok(())
    }

    /// Open a Control-lane packet with inline decryption.
    pub fn open<'a>(
        &mut self,
        packet: Unverified<'a>,
        now: u64,
    ) -> core::result::Result<Verified<'a>, Closed> {
        self.open_lane(MeshLane::Control, packet, now, true)
    }

    /// Open one packet on `lane` (RFC §4.4's two stages).
    ///
    /// Stage 1 bounds `Size`, decodes the header, checks the lane's replay
    /// window without mutating it and verifies the 16-byte Header MAC over
    /// `header || TLVs`. Stage 2 verifies the 32-byte Payload MAC if present,
    /// decrypts inline when asked and expands any stream layout before committing.
    pub fn open_lane<'a>(
        &mut self,
        lane: MeshLane,
        packet: Unverified<'a>,
        now: u64,
        decrypt_inline: bool,
    ) -> core::result::Result<Verified<'a>, Closed> {
        self.open_lane_detailed(lane, packet, now, decrypt_inline)
            .map_err(|_| Closed)
    }

    /// Open one packet on `lane` with a detailed rejection outcome.
    ///
    /// Identical verification and fail-closed semantics to [`Self::open_lane`]:
    /// every error zeroizes and closes the session.
    pub fn open_lane_detailed<'a>(
        &mut self,
        lane: MeshLane,
        packet: Unverified<'a>,
        now: u64,
        decrypt_inline: bool,
    ) -> core::result::Result<Verified<'a>, IngressReject> {
        let generation = self.recv_generation();
        if !self.authenticated {
            let reject = self.precheck_reject(lane, packet, generation);
            self.telemetry.record_security_reject(now);
            return Err(reject);
        }
        if self.send.is_closed() {
            let reject = self.precheck_reject(lane, packet, generation);
            self.telemetry.record_security_reject(now);
            self.fail();
            return Err(reject);
        }
        if self.send.deadline_passed(now) {
            let reject = self.precheck_reject(lane, packet, generation);
            self.telemetry.record_security_reject(now);
            self.fail();
            return Err(reject);
        }
        match self.open_checked_detailed(lane, packet, decrypt_inline, generation, now) {
            Ok(verified) => Ok(verified),
            Err(reject) => {
                if reject.deadline_expired {
                    self.telemetry.record_auth_drop(now);
                }
                self.fail();
                Err(reject)
            }
        }
    }

    /// The datagram-mesh ingress: identical Stage-1/Stage-2 verification to
    /// [`Self::open_lane`], but a malformed or unauthenticated datagram is
    /// dropped without closing the session (a spoofed source must not be
    /// able to tear down a live peer).
    pub fn open_lane_lossy<'a>(
        &mut self,
        lane: MeshLane,
        packet: Unverified<'a>,
        now: u64,
        decrypt_inline: bool,
    ) -> core::result::Result<Verified<'a>, Closed> {
        self.open_lane_lossy_detailed(lane, packet, now, decrypt_inline)
            .map_err(|_| Closed)
    }

    /// The datagram-mesh ingress with a detailed rejection outcome.
    ///
    /// Identical non-teardown semantics to [`Self::open_lane_lossy`]: a
    /// rejected datagram leaves the session and its keys intact.
    pub fn open_lane_lossy_detailed<'a>(
        &mut self,
        lane: MeshLane,
        packet: Unverified<'a>,
        now: u64,
        decrypt_inline: bool,
    ) -> core::result::Result<Verified<'a>, IngressReject> {
        let generation = self.recv_generation();
        if !self.authenticated || self.send.is_closed() {
            let reject = self.precheck_reject(lane, packet, generation);
            self.telemetry.record_security_reject(now);
            return Err(reject);
        }
        if self.send.deadline_passed(now) {
            let reject = self.precheck_reject(lane, packet, generation);
            self.telemetry.record_security_reject(now);
            return Err(reject);
        }
        if lane == MeshLane::BulkPage && self.config.features & FEAT_SACK_NACK != 0 {
            let rejection = {
                let buf = packet.as_slice();
                if !self.is_duplicate_bulk_candidate(lane, buf) {
                    None
                } else {
                    let sequence = ingress::attempted_sequence(buf, self.config.msize);
                    Some(ingress_reject(IngressStage::Replay, generation, lane, sequence).duplicate())
                }
            };
            if let Some(reject) = rejection {
                let buf = packet.take();
                let _ = self.verify_duplicate_bulk(lane, buf, generation, now);
                self.telemetry.record_security_reject(now);
                return Err(reject);
            }
        }
        match self.open_checked_detailed(lane, packet, decrypt_inline, generation, now) {
            Ok(verified) => Ok(verified),
            Err(reject) => {
                if reject.deadline_expired {
                    self.telemetry.record_auth_drop(now);
                }
                Err(reject)
            }
        }
    }

    fn is_duplicate_bulk_candidate(&self, lane: MeshLane, buf: &[u8]) -> bool {
        if buf.len() < HEADER_LEN {
            return false;
        }
        let Ok(header_bytes) = <&[u8; HEADER_LEN]>::try_from(&buf[..HEADER_LEN]) else {
            return false;
        };
        let header = Header::decode(header_bytes);
        if header.seq == u64::MAX {
            return false;
        }
        let mode = self.semantics[lane as usize];
        let window = &self.recv_window[lane as usize];
        matches!(window.check(header.seq, mode), Err(lane::ReplayError::ReplayOrOutOfOrder(_)))
            && window.is_duplicate(header.seq, mode)
    }

    fn verify_duplicate_bulk(
        &mut self,
        lane: MeshLane,
        buf: &[u8],
        generation: u32,
        now: u64,
    ) -> core::result::Result<Header, IngressReject> {
        let (header, ct_start, body_end, _) =
            self.stage1_header_detailed_inner(lane, buf, buf.len(), generation, false)?;
        if matches!(header.typ, wire::TACK | wire::RACK) {
            return Err(ingress_reject(
                IngressStage::Header,
                generation,
                lane,
                Some(header.seq),
            ));
        }
        let seq = header.seq;
        let mut sack_ack = None;
        if self.config.features & FEAT_SACK_NACK != 0
            && header.ext_mask & EXT_SACK_NACK != 0
        {
            let tlv_end = HEADER_LEN + header.ext_len as usize;
            let exts = tlv::parse(header.ext_mask, &buf[HEADER_LEN..tlv_end]).map_err(|_| {
                ingress_reject(IngressStage::Extensions, generation, lane, Some(seq))
            })?;
            sack_ack = exts.sack_nack;
        }
        if wire::FrameFlags::has_payload(header.flags) {
            let Some(tag_bytes) = buf.get(body_end..body_end + PAYLOAD_MAC_LEN) else {
                return Err(ingress_reject(
                    IngressStage::FrameSize,
                    generation,
                    lane,
                    Some(seq),
                ));
            };
            let Ok(tag) = <[u8; PAYLOAD_MAC_LEN]>::try_from(tag_bytes) else {
                return Err(ingress_reject(
                    IngressStage::FrameSize,
                    generation,
                    lane,
                    Some(seq),
                ));
            };
            if self.recv_keys[lane as usize]
                .verify_payload_mac(&buf[..body_end], &tag)
                .is_err()
            {
                return Err(IngressReject::new(IngressStage::PayloadMac, generation, lane)
                    .with_sequence(seq)
                    .payload_mac());
            }
        }
        let _ = ct_start;
        if self.config.features & FEAT_SACK_NACK != 0 {
            if let Ok(identity) =
                TransportIdentity::bulk(self.recv_direction(), generation, seq)
            {
                let _ = self.recv_reliable.receive(identity, now);
            }
            if let Some(ack) = sack_ack {
                let _ = self.apply_incoming_ack(ack, now);
            }
        }
        Ok(header)
    }

    fn note_security_reject(&self, now: u64, reject: IngressReject) -> IngressReject {
        self.telemetry.record_security_reject(now);
        reject
    }

    fn precheck_reject(
        &self,
        lane: MeshLane,
        packet: Unverified<'_>,
        generation: u32,
    ) -> IngressReject {
        let buf = packet.take();
        let sequence = ingress::attempted_sequence(buf, self.config.msize);
        ingress_reject(IngressStage::Header, generation, lane, sequence)
    }

    fn open_checked_detailed<'a>(
        &mut self,
        lane: MeshLane,
        packet: Unverified<'a>,
        decrypt_inline: bool,
        generation: u32,
        now: u64,
    ) -> core::result::Result<Verified<'a>, IngressReject> {
        let buf = packet.take();
        let frame_bytes = buf.len();
        let (header, ct_start, body_end, layout) =
            match self.stage1_header_detailed(lane, buf, buf.len(), generation) {
                Ok(parsed) => parsed,
                Err(reject) => {
                    if !reject.deadline_expired {
                        self.telemetry.record_security_reject(now);
                    }
                    return Err(reject);
                }
            };
        if matches!(header.typ, wire::TACK | wire::RACK) && lane != MeshLane::Metadata {
            return Err(self.note_security_reject(now, ingress_reject(
                IngressStage::Header,
                generation,
                lane,
                Some(header.seq),
            )));
        }
        let mut expanded = None;
        let flags = header.flags;
        let seq = header.seq;
        if wire::FrameFlags::has_payload(flags) {
            let Some(tag_bytes) = buf.get(body_end..body_end + PAYLOAD_MAC_LEN) else {
                return Err(self.note_security_reject(now, ingress_reject(
                    IngressStage::FrameSize,
                    generation,
                    lane,
                    Some(seq),
                )));
            };
            let Ok(tag) = <[u8; PAYLOAD_MAC_LEN]>::try_from(tag_bytes) else {
                return Err(self.note_security_reject(now, ingress_reject(
                    IngressStage::FrameSize,
                    generation,
                    lane,
                    Some(seq),
                )));
            };
            if self.recv_keys[lane as usize]
                .verify_payload_mac(&buf[..body_end], &tag)
                .is_err()
            {
                if lane == MeshLane::BulkPage && self.config.features & FEAT_SACK_NACK != 0 {
                    if let Ok(identity) =
                        TransportIdentity::bulk(self.recv_direction(), generation, seq)
                    {
                        self.recv_reliable.note_payload_failure(identity, now);
                    }
                }
                return Err(self.note_security_reject(now, IngressReject::new(IngressStage::PayloadMac, generation, lane)
                    .with_sequence(seq)
                    .payload_mac()));
            }
            let keys = &self.recv_keys[lane as usize];
            let body = &mut buf[ct_start..body_end];
            if let Some(layout) = layout {
                if !decrypt_inline {
                    return Err(self.note_security_reject(now, ingress_reject(
                        IngressStage::Decrypt,
                        generation,
                        lane,
                        Some(seq),
                    )));
                }
                match sparse::open(keys, &header, layout, body) {
                    Ok(bytes) => expanded = Some(bytes),
                    Err(_) => {
                        return Err(self.note_security_reject(now, ingress_reject(
                            IngressStage::Decrypt,
                            generation,
                            lane,
                            Some(seq),
                        )));
                    }
                }
            } else if decrypt_inline && crypt_body(keys, seq, header.typ, body).is_err() {
                return Err(self.note_security_reject(now, ingress_reject(
                    IngressStage::Decrypt,
                    generation,
                    lane,
                    Some(seq),
                )));
            }
        }
        let mut sack_ack = None;
        if self.config.features & FEAT_SACK_NACK != 0
            && header.ext_mask & EXT_SACK_NACK != 0
        {
            let tlv_end = HEADER_LEN + header.ext_len as usize;
            let exts = match tlv::parse(header.ext_mask, &buf[HEADER_LEN..tlv_end]) {
                Ok(exts) => exts,
                Err(_) => {
                    return Err(self.note_security_reject(now, ingress_reject(
                        IngressStage::Extensions,
                        generation,
                        lane,
                        Some(seq),
                    )));
                }
            };
            sack_ack = exts.sack_nack;
        }
        let deferred = lane == MeshLane::BulkPage && !decrypt_inline;
        let verified = match Verified::new_verified(header, buf, deferred, expanded) {
            Ok(verified) => verified,
            Err(_) => {
                return Err(self.note_security_reject(now, ingress_reject(
                    IngressStage::Body,
                    generation,
                    lane,
                    Some(seq),
                )));
            }
        };
        if matches!(header.typ, wire::TSTREAM | wire::RSTREAM)
            && header.ext_mask & super::EXT_CAP_TOKEN != 0
        {
            self.disable_lz4_bulk();
        }
        self.recv_window[lane as usize].commit(seq);
        if self.config.features & FEAT_SACK_NACK != 0 {
            if matches!(header.typ, wire::TACK | wire::RACK) {
                if let Some(ack) = sack_ack {
                    let _ = self.apply_incoming_ack(ack, now);
                }
            } else if lane == MeshLane::BulkPage {
                if let Ok(identity) =
                    TransportIdentity::bulk(self.recv_direction(), generation, seq)
                {
                    let _ = self.recv_reliable.receive(identity, now);
                }
                if let Some(ack) = sack_ack {
                    let _ = self.apply_incoming_ack(ack, now);
                }
            } else if let Some(ack) = sack_ack {
                let _ = self.apply_incoming_ack(ack, now);
            }
        }
        self.telemetry.record_rx(now, frame_bytes);
        Ok(verified)
    }



    /// Bound the prefix, check header rules and probe replay state, then
    /// verify the Header MAC before parsing TLVs or allocating payload space.
    pub fn verify_header_stage<'a>(
        &mut self,
        lane: MeshLane,
        prefix: &'a [u8],
    ) -> core::result::Result<StagedHeader<'a>, Closed> {
        if !self.authenticated {
            return Err(Closed);
        }
        if prefix.len() < HEADER_LEN {
            self.fail();
            return Err(Closed);
        }
        let Ok(size_prefix) = <[u8; 4]>::try_from(&prefix[..4]) else {
            self.fail();
            return Err(Closed);
        };
        let Ok(size) = frame_size(&size_prefix, self.config.msize) else {
            self.fail();
            return Err(Closed);
        };
        let Ok(header_bytes) = <&[u8; HEADER_LEN]>::try_from(&prefix[..HEADER_LEN]) else {
            self.fail();
            return Err(Closed);
        };
        let header = Header::decode(header_bytes);
        let ext_len = header.ext_len as usize;
        let Some(hdr_end) = HEADER_LEN.checked_add(ext_len) else {
            self.fail();
            return Err(Closed);
        };
        let Some(ct_start) = hdr_end.checked_add(HEADER_MAC_LEN) else {
            self.fail();
            return Err(Closed);
        };
        if prefix.len() < ct_start {
            self.fail();
            return Err(Closed);
        }
        if check_header_with_features(&header, size, self.config.features).is_err() {
            self.fail();
            return Err(Closed);
        }
        if self.recv_window[lane as usize]
            .check(header.seq, self.semantics[lane as usize])
            .is_err()
        {
            self.fail();
            return Err(Closed);
        }
        let Ok(header_mac) = <[u8; HEADER_MAC_LEN]>::try_from(&prefix[hdr_end..ct_start]) else {
            self.fail();
            return Err(Closed);
        };
        if self.recv_keys[lane as usize]
            .verify_header_mac(&prefix[..hdr_end], &header_mac)
            .is_err()
        {
            self.fail();
            return Err(Closed);
        }
        let Some(tlv_area) = prefix.get(HEADER_LEN..hdr_end) else {
            self.fail();
            return Err(Closed);
        };
        let Ok(extensions) = tlv::parse(header.ext_mask, tlv_area) else {
            self.fail();
            return Err(Closed);
        };
        let body_len = if wire::FrameFlags::has_payload(header.flags) {
            size.checked_sub(ct_start + PAYLOAD_MAC_LEN).ok_or(Closed).map_err(|_| {
                self.fail();
                Closed
            })?
        } else {
            0
        };
        if !self.layout_matches(lane, &header, body_len, &extensions) {
            self.fail();
            return Err(Closed);
        }
        Ok(StagedHeader { header, extensions, body_offset: ct_start, body_len })
    }

    fn layout_matches(&self, lane: MeshLane, h: &Header, len: usize, exts: &Exts<'_>) -> bool {
        let Some(layout) = exts.bulk_layout else { return msg::layout_matches(h, len, exts) };
        self.sparse_bulk_enabled() && lane == MeshLane::BulkPage && h.tag != REKEY_TAG
            && h.flags & wire::FrameFlags::REKEY_EXCHANGE == 0
            && h.typ == sparse::stream_opcode(self.recv_direction())
            && (layout.flags() == ds::bulk::ZERO
                || (matches!(self.bulk, sparse::Mode::Lz4(_)) && exts.cap_token.is_none()))
            && sparse::valid_header(h, len, exts, layout, self.msize())
    }

    fn stage1_header_inner(
        &mut self,
        lane: MeshLane,
        buf: &[u8],
        size: usize,
        fatal: bool,
    ) -> core::result::Result<(Header, usize, usize, Option<Layout>), Closed> {
        let generation = self.recv_generation();
        match self.stage1_header_detailed(lane, buf, size, generation) {
            Ok(staged) => Ok(staged),
            Err(_) => {
                if fatal {
                    self.fail();
                }
                Err(Closed)
            }
        }
    }

    fn stage1_header_detailed(
        &self,
        lane: MeshLane,
        buf: &[u8],
        size: usize,
        generation: u32,
    ) -> core::result::Result<(Header, usize, usize, Option<Layout>), IngressReject> {
        self.stage1_header_detailed_inner(lane, buf, size, generation, true)
    }

    fn stage1_header_detailed_inner(
        &self,
        lane: MeshLane,
        buf: &[u8],
        size: usize,
        generation: u32,
        check_replay: bool,
    ) -> core::result::Result<(Header, usize, usize, Option<Layout>), IngressReject> {
        let early_sequence = |stage| {
            let sequence = ingress::attempted_sequence(buf, self.config.msize);
            ingress_reject(stage, generation, lane, sequence)
        };
        if buf.len() < MIN_PACKET_LEN || buf.len() > size {
            return Err(early_sequence(IngressStage::FrameSize));
        }
        let Ok(header_bytes) = <&[u8; HEADER_LEN]>::try_from(&buf[..HEADER_LEN]) else {
            return Err(early_sequence(IngressStage::Header));
        };
        let header = Header::decode(header_bytes);
        let seq = Some(header.seq);
        let ext_len = header.ext_len as usize;
        let Some(hdr_end) = HEADER_LEN.checked_add(ext_len) else {
            return Err(ingress_reject(IngressStage::Header, generation, lane, seq));
        };
        let Some(ct_start) = hdr_end.checked_add(HEADER_MAC_LEN) else {
            return Err(ingress_reject(IngressStage::Header, generation, lane, seq));
        };
        if buf.len() < ct_start {
            return Err(ingress_reject(IngressStage::Header, generation, lane, seq));
        }
        if header.size as usize != size {
            return Err(ingress_reject(IngressStage::FrameSize, generation, lane, seq));
        }
        let unknown_mandatory = header.ext_mask & EXT_MANDATORY_MASK & !EXT_KNOWN != 0;
        if check_header_with_features(&header, size, self.config.features).is_err() {
            let stage = if unknown_mandatory {
                IngressStage::Extensions
            } else {
                IngressStage::Header
            };
            return Err(ingress_reject(stage, generation, lane, seq));
        }
        let mode = self.semantics[lane as usize];
        let window = &self.recv_window[lane as usize];
        if check_replay {
            if let Err(error) = window.check(header.seq, mode) {
                let mut reject = ingress_reject(IngressStage::Replay, generation, lane, seq);
                let duplicate = match error {
                    lane::ReplayError::ReplayOrOutOfOrder(_) => {
                        window.is_duplicate(header.seq, mode)
                    }
                    lane::ReplayError::SequenceExhausted => false,
                };
                if duplicate {
                    reject = reject.duplicate();
                }
                return Err(reject);
            }
        }
        let Ok(header_mac) = <[u8; HEADER_MAC_LEN]>::try_from(&buf[hdr_end..ct_start]) else {
            return Err(ingress_reject(
                IngressStage::HeaderMac,
                generation,
                lane,
                seq,
            ));
        };
        if self.recv_keys[lane as usize]
            .verify_header_mac(&buf[..hdr_end], &header_mac)
            .is_err()
        {
            return Err(ingress_reject(
                IngressStage::HeaderMac,
                generation,
                lane,
                seq,
            ));
        }
        let Some(tlv_area) = buf.get(HEADER_LEN..hdr_end) else {
            return Err(ingress_reject(
                IngressStage::Extensions,
                generation,
                lane,
                seq,
            ));
        };
        let extensions = match tlv::parse(header.ext_mask, tlv_area) {
            Ok(extensions) => extensions,
            Err(error) => {
                let reject = ingress_reject(
                    IngressStage::Extensions,
                    generation,
                    lane,
                    seq,
                );
                return Err(if tlv::is_deadline_expired_error(error) {
                    reject.mark_deadline_expired()
                } else {
                    reject
                });
            }
        };
        let has_payload = wire::FrameFlags::has_payload(header.flags);
        let Some(body_end) = (if has_payload {
            size.checked_sub(PAYLOAD_MAC_LEN)
        } else {
            Some(ct_start)
        }) else {
            return Err(ingress_reject(IngressStage::Header, generation, lane, seq));
        };
        if body_end < ct_start
            || !self.layout_matches(lane, &header, body_end - ct_start, &extensions)
        {
            return Err(ingress_reject(
                IngressStage::Layout,
                generation,
                lane,
                seq,
            ));
        }
        Ok((header, ct_start, body_end, extensions.bulk_layout))
    }

    /// Ordinary reads can arrive on Control or BulkPage. Disambiguate by
    /// authenticated header, without consuming a nonce or retrying a payload.
    pub(crate) fn reply_header(
        &mut self, control: &[u8], now: u64,
    ) -> core::result::Result<(MeshLane, Header, usize), Closed> {
        if !self.authenticated || self.is_closed() || self.send.deadline_passed(now) {
            self.fail();
            return Err(Closed);
        }
        let size = self.frame_len(control.get(..4).ok_or(Closed)?.try_into().map_err(|_| Closed)?)?;
        if control.get(4) == Some(&wire::RREAD)
            && control.get(7).copied().is_some_and(wire::FrameFlags::is_page_aligned)
            && let Ok((h, start, end, _)) = self.stage1_header_detailed_inner(
                MeshLane::BulkPage,
                control,
                size,
                self.recv_generation(),
                false,
            )
        {
            return Ok((MeshLane::BulkPage, h, end - start));
        }
        let lane = if control.get(4) == Some(&wire::RSTREAM) {
            MeshLane::BulkPage
        } else if matches!(
            control.get(4),
            Some(&wire::TACK | &wire::RACK | &wire::RSYNC | &wire::RCOMPOUND)
        ) {
            MeshLane::Metadata
        } else {
            MeshLane::Control
        };
        let (h, start, end, _) = self.stage1_header_inner(lane, control, size, true)?;
        Ok((lane, h, end - start))
    }

    pub(crate) fn open_page(
        &mut self, control: &[u8], mut count: [u8; 4], data: &[u8],
        trailer: &[u8; PAYLOAD_MAC_LEN], now: u64,
    ) -> core::result::Result<VerifiedPage, Closed> {
        let lane = MeshLane::BulkPage;
        let stage = self.verify_header_stage(lane, control)?;
        let h = stage.header;
        let sack_ack = stage.extensions.sack_nack;
        if self.is_closed() || self.send.deadline_passed(now) || h.typ != wire::RREAD
            || !wire::FrameFlags::is_page_aligned(h.flags) || h.flags & wire::FrameFlags::REKEY_EXCHANGE != 0
            || h.tag == REKEY_TAG || control.len() != stage.body_offset
            || !(1..=PAGE_LEN).contains(&data.len()) || stage.body_len != count.len() + data.len()
        {
            self.fail();
            return Err(Closed);
        }
        let mut mac = self.recv_keys[lane as usize].as_direction().mac();
        mac.update(lane::PKT_MAC_DOMAIN);
        mac.update(control);
        mac.update(&count);
        mac.update(data);
        if mac.verify(trailer).is_err()
            || self.decrypt_lane_prefix(lane, h.seq, &mut count).is_err()
            || u32::from_le_bytes(count) as usize != data.len()
        {
            if self.config.features & FEAT_SACK_NACK != 0 {
                if let Ok(identity) =
                    TransportIdentity::bulk(self.recv_direction(), self.recv_generation(), h.seq)
                {
                    self.recv_reliable.note_payload_failure(identity, now);
                }
            }
            self.fail();
            return Err(Closed);
        }
        self.recv_window[lane as usize].commit(h.seq);
        let generation = self.recv_generation();
        if self.config.features & FEAT_SACK_NACK != 0 {
            if let Ok(identity) =
                TransportIdentity::bulk(self.recv_direction(), generation, h.seq)
            {
                let _ = self.recv_reliable.receive(identity, now);
            }
            if let Some(ack) = sack_ack {
                let _ = self.apply_incoming_ack(ack, now);
            }
        }
        self.telemetry
            .record_rx(now, control.len() + count.len() + data.len() + trailer.len());
        Ok(VerifiedPage { header: h, generation, count: u32::from_le_bytes(count) })
    }

    /// Derivation can precede the peer's RX marker.
    pub(crate) fn recv_generation(&self) -> u32 {
        let pending = self.rekey.pending[dir_index(self.recv_direction())].is_some();
        self.generation.saturating_sub(u32::from(pending))
    }

    /// Decrypt the parameter block of a page-aligned data body at ChaCha20
    /// block counter 0 (RFC 9200 §6.2).  The 4 KiB data pages stay sealed.
    pub fn decrypt_lane_prefix(
        &self,
        lane: MeshLane,
        packet_seq_nonce: u64,
        buf: &mut [u8],
    ) -> crate::Result<()> {
        if buf.len() > msg::MAX_PARAMS_LEN {
            return Err("chan: a parameter block is at most one ChaCha20 block");
        }
        self.recv_keys[lane as usize]
            .keystream(packet_seq_nonce, 0, buf)
            .map_err(|_| "chan: parameter keystream failed")
    }

    /// Decrypt one 4 KiB DMA page of a BulkPage frame at ChaCha20 counter
    /// `1 + 64 * page_idx` (RFC §9.1).
    pub fn decrypt_single_dma_page(
        &self,
        lane: MeshLane,
        packet_seq_nonce: u64,
        page_idx: u32,
        frame: &mut [u8; PAGE_LEN],
    ) -> crate::Result<()> {
        let counter = 1u32
            .checked_add(64u32.checked_mul(page_idx).ok_or("chan: DMA page index overflows")?)
            .ok_or("chan: DMA block counter overflows")?;
        self.recv_keys[lane as usize]
            .keystream(packet_seq_nonce, counter, frame)
            .map_err(|_| "chan: DMA keystream counter overflow")
    }

    /// Frame a received packet from its 4-byte `Size` prefix (WIRE-03).
    ///
    /// Applies `wire::frame_size` with this session's negotiated msize and
    /// returns the whole packet length.  Only `Size` is read.
    pub fn frame_len(&mut self, prefix: &[u8; 4]) -> core::result::Result<usize, Closed> {
        if !self.authenticated || self.send.is_closed() {
            return Err(Closed);
        }
        match frame_size(prefix, self.config.msize) {
            Ok(size) => Ok(size),
            Err(_) => {
                self.fail();
                Err(Closed)
            }
        }
    }

    /// Open a received packet from its raw bytes (WIRE-03).
    ///
    /// Builds the bounded `Unverified` with this session's msize and hands it
    /// to [`Session::open`].
    pub fn receive<'a>(
        &mut self,
        packet: &'a mut [u8],
        now: u64,
    ) -> core::result::Result<Verified<'a>, Closed> {
        self.receive_lane(packet, now, MeshLane::Control)
    }

    /// Open one sized packet on `lane`; the lane-aware twin of [`Self::receive`].
    pub fn receive_lane<'a>(
        &mut self,
        packet: &'a mut [u8],
        now: u64,
        lane: MeshLane,
    ) -> core::result::Result<Verified<'a>, Closed> {
        self.receive_lane_detailed(packet, now, lane)
            .map_err(|_| Closed)
    }

    /// Open one sized raw packet on `lane` with a detailed rejection outcome.
    ///
    /// Identical fail-closed semantics to [`Self::receive_lane`]: a framing
    /// error or any later rejection zeroizes and closes the session.
    pub fn receive_lane_detailed<'a>(
        &mut self,
        packet: &'a mut [u8],
        now: u64,
        lane: MeshLane,
    ) -> core::result::Result<Verified<'a>, IngressReject> {
        let generation = self.recv_generation();
        let sequence = ingress::attempted_sequence(packet, self.config.msize);
        if !self.authenticated {
            return Err(ingress_reject(IngressStage::Header, generation, lane, sequence));
        }
        match Unverified::new(packet, self.config.msize) {
            Ok(unverified) => self.open_lane_detailed(lane, unverified, now, true),
            Err(_) => {
                let reject = ingress_reject(
                    IngressStage::FrameSize,
                    generation,
                    lane,
                    sequence,
                );
                self.fail();
                Err(reject)
            }
        }
    }

    /// The single failure path: zeroize and close.
    ///
    /// Both directions' keys (the send and receive slots) are overwritten with
    /// zeros, both counters are zeroed, and the closed flag is set.  The
    /// re-key state's pending and superseded keys, the exchange secret and the
    /// seam's output buffer join the same call.  The zeroized values stay in
    /// their slots, so `keys_zeroized` has something to read.
    fn fail(&mut self) {
        // The send keys sit behind the per-direction lock, so this reaches
        // them through it; the receive keys are single-reader and are
        // zeroized directly (D-15, D-21).  The re-key state's pending and
        // superseded keys join the same path.
        self.send.fail();
        for lane in self.recv_keys.iter_mut() {
            lane.zeroize();
        }
        self.recv_window = [ReplayWindow::new(); MeshLane::COUNT];
        self.rekey.fail();
        self.recv_reliable = ReliableReceiver::new(self.config.ack_delay_ms);
        self.pending_retransmits.clear();
        self.peer_ack_generation = 0;
    }

    /// The orderly close: the same zeroize-and-close path as a failure (D-15).
    pub fn teardown(&mut self) {
        self.fail();
    }

    /// Whether this session has closed.
    pub fn is_closed(&self) -> bool {
        self.send.is_closed()
    }

    /// Whether every key this session holds is zero.
    ///
    /// Covers both directions' keys, the re-key state's pending and
    /// superseded slots, the exchange secret and the seam's output buffer.
    /// Computed from the key storage, never from the closed flag, so a
    /// `fail()` or `teardown()` that set the flag without zeroizing answers
    /// `false`.  It reveals no key material, only `true` or `false`, and
    /// exists so an orderly teardown can be checked (D-15).  The send keys are
    /// read through the per-direction lock (D-21).
    pub fn keys_zeroized(&self) -> bool {
        self.send.keys_zeroized()
            && self.recv_keys.iter().all(LaneKeys::is_zeroized)
            && self.rekey.keys_zeroized()
    }

    /// Whether the in-band exchange secret and the seam's output buffer are
    /// zero.
    ///
    /// True exactly when the re-key state holds no exchange secret and every
    /// byte of the seam's output buffer is zero. Computed from that storage,
    /// never from a flag, so a failure path that skipped the scrub answers
    /// `false` (CR-01, WIRE-03). It reveals no key material, only `true` or
    /// `false` (WIRE-05 prohibition).
    pub fn exchange_secret_zeroized(&self) -> bool {
        self.rekey.secret.is_none() && self.rekey.out.iter().all(|&byte| byte == 0)
    }

    /// Whether a re-key is due: the send counter has reached the configured
    /// threshold and none is running or waiting to be acknowledged (D-19).
    ///
    /// The state is idle exactly when no exchange is running, no derived keys
    /// are waiting for a marker, no request is outstanding, both pending slots
    /// are empty and no acknowledgement deadline is outstanding; a later
    /// threshold crossing then starts another exchange (WR-01).
    /// The generation the session's keys currently belong to.
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// A snapshot of the receive-direction lane keys (a pager's materializer
    /// contract).  The caller never writes them back.
    pub fn recv_keys_snapshot(&self) -> [LaneKeys; MeshLane::COUNT] {
        self.recv_keys.clone()
    }

    /// True while an exchange, its markers, or an acknowledgement is still
    /// outstanding.  The live pump uses this to know when to stop reading.
    pub fn rekey_in_progress(&self) -> bool {
        self.rekey.active
            || self.rekey.ready
            || self.rekey.request_sent
            || self.rekey.pending[0].is_some()
            || self.rekey.pending[1].is_some()
    }

    pub fn rekey_due(&self) -> bool {
        !self.send.is_closed()
            && !self.rekey.active
            && !self.rekey.ready
            && !self.rekey.request_sent
            && self.rekey.pending[0].is_none()
            && self.rekey.pending[1].is_none()
            && self.send.deadline().is_none()
            && self.send.seq_reached(self.config.rekey_after_packets)
    }

    /// The state of a direction's superseded (old-generation) key slot.
    ///
    /// Computed from `is_zeroized()` on the slot, never from a flag, so a
    /// cutover that skipped its `zeroize` call reports `Held` (D-20 steps 2,
    /// 3 and 4).
    pub fn superseded_keys(&self, direction: Direction) -> Superseded {
        if direction == self.send_direction {
            self.send.superseded_state()
        } else {
            match &self.rekey.recv_superseded {
                None => Superseded::None,
                Some(keys) if keys.iter().all(LaneKeys::is_zeroized) => Superseded::Zeroized,
                Some(_) => Superseded::Held,
            }
        }
    }

    /// The deadline check without the close: shared by `poll`, `seal` and `open`.
    fn deadline_expired(&self, now: u64) -> bool {
        self.send.deadline_passed(now)
    }

    /// Drive the in-band re-key state machine one step and return the sealed
    /// packets to send next (D-18 to D-20, RESEARCH Pattern 4).
    ///
    /// `incoming` is one decoded message just received, with its header tag
    /// ([`RekeyIncoming`]); `None` lets this end emit whatever it has to send
    /// next (a `Tauth`, a `REQUEST` or its own marker).  The caller routes every
    /// opened message with [`is_rekey_traffic`] and hands ordinary messages to
    /// its 9P layer; the message that arrives here is exchange or control
    /// traffic.  The exchange travels sealed: this method seals each message
    /// under the session's current keys and the caller puts the returned
    /// packets on the wire.  Every deadline comparison uses only `now` (F4).
    pub fn rekey_step(
        &mut self,
        exchange: &mut dyn SessionExchange,
        incoming: Option<RekeyIncoming<'_>>,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, Closed> {
        self.rekey_step_with_drain(exchange, incoming, now, &mut |_, _| Ok(()))
    }

    /// [`Self::rekey_step`] with the retiring-generation drain seam.
    ///
    /// `drain` runs with the generation being retired and that generation's
    /// receive-direction lane keys **before** those keys are zeroized, so a
    /// demand-paged `BulkPage` backing table can materialize every still-sealed
    /// frame under exactly the keys the wire sealed them with (DIST-16).
    pub fn rekey_step_with_drain(
        &mut self,
        exchange: &mut dyn SessionExchange,
        incoming: Option<RekeyIncoming<'_>>,
        now: u64,
        drain: &mut dyn FnMut(
            u32,
            &[LaneKeys; MeshLane::COUNT],
        ) -> core::result::Result<(), Closed>,
    ) -> core::result::Result<Vec<Vec<u8>>, Closed> {
        if !self.authenticated {
            return Err(Closed);
        }
        if self.send.is_closed() {
            // The session finishes the zeroization of a self-closed send half
            // (WR-02).
            self.fail();
            return Err(Closed);
        }
        if self.deadline_expired(now) {
            self.fail();
            return Err(Closed);
        }
        let mut packets = Vec::new();
        let emit = incoming.is_none();


        if let Some(incoming) = incoming {
            self.rekey_handle(incoming, exchange, now, drain, &mut packets)?;
        }

        // With nothing to answer, emit a marker once the exchange finished, or
        // start an exchange when this end's threshold (or the peer's request)
        // asked for one.
        if emit {
            if self.rekey.ready && !self.rekey.own_marker_sent {
                self.drive_drain_and_marker(now, &mut packets)?;
            } else if !self.rekey.active && !self.rekey.ready && self.rekey_due() {
                if self.send_direction == Direction::ClientToServer {
                    self.begin_client_exchange(&mut packets)?;
                } else {
                    self.send_request(&mut packets)?;
                }
            }
        }

        Ok(packets)
    }

    /// Dispatch one decoded message into the re-key state machine.
    ///
    /// The tag is the discriminator (P9): control traffic must carry `NOTAG`
    /// (P3), exchange traffic is what [`is_rekey_traffic`] accepts, and any
    /// other message is ordinary traffic - it leaves every field of the re-key
    /// state as it was and returns no packet.  A message carrying the reserved
    /// tag that does not fit the route is a protocol violation and closes.
    fn rekey_handle(
        &mut self,
        incoming: RekeyIncoming<'_>,
        exchange: &mut dyn SessionExchange,
        now: u64,
        drain: RetiringDrain<'_>,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        let RekeyIncoming { tag, message } = incoming;
        match message {
            msg::Msg::Trekey {
                kind,
                generation,
                confirm,
            }
            | msg::Msg::Rrekey {
                kind,
                generation,
                confirm,
            } => {
                // P3 pins NOTAG for every control message; any other tag is a
                // violation, whatever the kind.
                if tag != REKEY_TAG {
                    self.fail();
                    return Err(Closed);
                }
                match *kind {
                    msg::REKEY_REQUEST => {
                        // Only the client drives the exchange; a server already
                        // waiting ignores a stray request.
                        if self.send_direction == Direction::ClientToServer
                            && !self.rekey.active
                            && !self.rekey.ready
                        {
                            self.begin_client_exchange(packets)?;
                        }
                        Ok(())
                    }
                    msg::REKEY_MARKER => self.handle_marker(*generation, drain, packets),
                    msg::REKEY_ACK => self.handle_ack(*generation, confirm),
                    msg::REKEY_CANCEL => self.handle_cancel(*generation, confirm),
                    _ => {
                        self.fail();
                        Err(Closed)
                    }
                }
            }
            msg::Msg::Tauth { .. }
            | msg::Msg::Rauth { .. }
            | msg::Msg::Twrite { .. }
            | msg::Msg::Rwrite { .. }
            | msg::Msg::Tread { .. }
            | msg::Msg::Rread { .. }
            | msg::Msg::Tstream { .. }
            | msg::Msg::Rstream { .. } => {
                if !is_rekey_traffic(tag, message) {
                    // A reserved-tag message that does not fit the exchange
                    // route (a wrong fid, say) reopens CR-02; any other tag is
                    // ordinary traffic and is never consumed (P9).
                    if tag == crate::devmnt::NOTAG {
                        self.fail();
                        return Err(Closed);
                    }
                    return Ok(());
                }
                self.exchange_incoming(message, exchange, now, packets)
            }
            msg::Msg::Tcompound { .. } | msg::Msg::Rcompound { .. } => {
                // The second P9 amendment puts a NOTAG compound in exchange
                // space, but the exchange dispatches neither type, so a NOTAG
                // compound must fail closed (and zeroize). Any other tag is
                // ordinary traffic and leaves the state machine untouched.
                if is_rekey_traffic(tag, message) {
                    self.fail();
                    return Err(Closed);
                }
                Ok(())
            }
            _ => {
                // No other message type may carry the reserved tag.
                if tag == crate::devmnt::NOTAG {
                    self.fail();
                    return Err(Closed);
                }
                Ok(())
            }
        }
    }

    /// Begin an exchange as the client: chain the transcript, send `Tauth`.
    fn begin_client_exchange(
        &mut self,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        self.rekey.start(&self.transcript);
        let tauth = msg::Msg::Tauth {
            afid: REKEY_AFID,
            uname: b"none".to_vec(),
            aname: Vec::new(),
        };
        self.send_exchange(wire::TAUTH, REKEY_EXCHANGE_TAG, &tauth, packets)?;
        self.rekey.phase = ExPhase::AwaitingRauth;
        Ok(())
    }

    /// Ask the peer to start an exchange (a server that reached the threshold
    /// first): send `Rrekey` kind `REQUEST` (D-18, RESEARCH Pattern 4 step 1).
    fn send_request(&mut self, packets: &mut Vec<Vec<u8>>) -> core::result::Result<(), Closed> {
        let request = msg::Msg::Rrekey {
            kind: msg::REKEY_REQUEST,
            generation: self.generation.saturating_add(1),
            confirm: [0u8; 32],
        };
        self.send_control(&request, packets)?;
        self.rekey.request_sent = true;
        Ok(())
    }

    /// Send this end's own direction's marker, then cut that direction over.
    fn send_own_marker(
        &mut self,
        now: u64,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        let index = dir_index(self.send_direction);
        let Some(new_keys) = self.rekey.pending[index].take() else {
            self.fail();
            return Err(Closed);
        };
        let generation = self.generation;
        let marker = match self.send_direction {
            Direction::ClientToServer => msg::Msg::Trekey {
                kind: msg::REKEY_MARKER,
                generation,
                confirm: [0u8; 32],
            },
            Direction::ServerToClient => msg::Msg::Rrekey {
                kind: msg::REKEY_MARKER,
                generation,
                confirm: [0u8; 32],
            },
        };
        let mut body = Vec::new();
        if msg::encode_body(&marker, &mut body).is_err() {
            self.fail();
            return Err(Closed);
        }
        let (typ, tag) = self.control_type_tag();
        let deadline = crate::clock::deadline_after(now, self.config.rekey_ack_timeout_ms);
        let packet = self.send.marker_and_switch(typ, tag, &body, new_keys, deadline)?;
        packets.push(packet);
        self.rekey.own_marker_sent = true;
        self.rekey.drain_started_ms = None;
        Ok(())
    }

    fn any_direction_cut_over(&self) -> bool {
        self.rekey.own_marker_sent
            || self.rekey.pending[dir_index(self.send_direction)].is_none()
            || self.rekey.pending[dir_index(self.recv_direction())].is_none()
    }

    fn drive_drain_and_marker(
        &mut self,
        now: u64,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        let reliable = self.config.features & FEAT_SACK_NACK != 0;
        let scope = AckScope::bulk(self.send_direction, self.send_generation());
        let retained = self.send.retained_len_for(scope);
        if !reliable || retained == 0 {
            self.rekey.drain_started_ms = None;
            return self.send_own_marker(now, packets);
        }
        self.send.set_bulk_paused(true);
        let start = *self.rekey.drain_started_ms.get_or_insert(now);
        if now.saturating_sub(start) >= crate::clock::REKEY_DRAIN_TIMEOUT_MS {
            if self.any_direction_cut_over() {
                self.fail();
                return Err(Closed);
            }
            return self.send_cancel_candidate(packets);
        }
        Ok(())
    }

    fn send_cancel_candidate(
        &mut self,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        if !self.send.can_resume_generation() {
            self.fail();
            return Err(Closed);
        }
        let candidate = self.generation;
        let message = match self.send_direction {
            Direction::ClientToServer => msg::Msg::Trekey {
                kind: msg::REKEY_CANCEL,
                generation: candidate,
                confirm: [0u8; 32],
            },
            Direction::ServerToClient => msg::Msg::Rrekey {
                kind: msg::REKEY_CANCEL,
                generation: candidate,
                confirm: [0u8; 32],
            },
        };
        let mut body = Vec::new();
        if msg::encode_body(&message, &mut body).is_err() {
            self.fail();
            return Err(Closed);
        }
        let (typ, tag) = self.control_type_tag();
        let packet = match self.send.seal_single(
            MeshLane::Control,
            typ,
            tag,
            [0u8; 8],
            &Exts::default(),
            &body,
            None,
        ) {
            Ok(packet) => packet,
            Err(_) => {
                self.fail();
                return Err(Closed);
            }
        };
        packets.push(packet);
        self.resume_after_cancel(candidate, false)
    }

    fn resume_after_cancel(
        &mut self,
        candidate: u32,
        duplicate: bool,
    ) -> core::result::Result<(), Closed> {
        if candidate != self.generation {
            self.fail();
            return Err(Closed);
        }
        if !duplicate && self.any_direction_cut_over() {
            self.fail();
            return Err(Closed);
        }
        if let Some(keys) = &mut self.rekey.pending[0] {
            for lane in keys.iter_mut() {
                lane.zeroize();
            }
        }
        if let Some(keys) = &mut self.rekey.pending[1] {
            for lane in keys.iter_mut() {
                lane.zeroize();
            }
        }
        self.rekey.pending = [None, None];
        self.generation = candidate.saturating_sub(1);
        self.peer_ack_generation = self.generation;
        if let Some(previous) = self.rekey.previous_transcript.take() {
            self.transcript = previous;
        }
        self.rekey.ready = false;
        self.rekey.active = false;
        self.rekey.request_sent = false;
        self.rekey.own_marker_sent = false;
        self.rekey.phase = ExPhase::Idle;
        self.rekey.transcript = None;
        self.rekey.drain_started_ms = None;
        self.rekey.last_cancelled = Some(candidate);
        self.send.set_bulk_paused(false);
        let cleared = self
            .send
            .clear_reliability_scope(AckScope::bulk(self.send_direction, candidate));
        self.telemetry.retire_inflight(cleared);
        self.recv_reliable.clear_generation(candidate);
        Ok(())
    }

    fn handle_cancel(
        &mut self,
        generation: u32,
        confirm: &[u8; 32],
    ) -> core::result::Result<(), Closed> {
        if confirm != &[0u8; 32] {
            self.fail();
            return Err(Closed);
        }
        if self.rekey.last_cancelled == Some(generation)
            && self.generation.saturating_add(1) == generation
            && !self.rekey.active
            && !self.rekey.ready
        {
            return Ok(());
        }
        if generation != self.generation
            || !self.rekey.ready
            || self.any_direction_cut_over()
            || self.rekey.pending[0].is_none()
            || self.rekey.pending[1].is_none()
        {
            self.fail();
            return Err(Closed);
        }
        if !self.send.can_resume_generation() {
            self.fail();
            return Err(Closed);
        }
        self.resume_after_cancel(generation, false)
    }

    /// Handle the peer's cutover marker and acknowledge the key change.
    fn handle_marker(
        &mut self,
        generation: u32,
        drain: RetiringDrain<'_>,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        let index = dir_index(self.recv_direction());
        if self.rekey.last_cancelled == Some(generation)
            || generation != self.generation
            || self.rekey.pending[index].is_none()
        {
            self.fail();
            return Err(Closed);
        }
        let Some(new_keys) = self.rekey.pending[index].take() else {
            self.fail();
            return Err(Closed);
        };
        let mut old = core::mem::replace(&mut self.recv_keys, new_keys);
        // DIST-16: materialize every still-sealed frame under the retiring
        // generation's keys BEFORE they are scrubbed (strict forward secrecy).
        let retiring_gen = generation.saturating_sub(1);
        if drain(retiring_gen, &old).is_err() {
            for lane in &mut old {
                lane.zeroize();
            }
            self.rekey.recv_superseded = Some(old);
            self.fail();
            return Err(Closed);
        }
        for lane in &mut old {
            lane.zeroize();
        }
        self.rekey.recv_superseded = Some(old);
        self.recv_window = [ReplayWindow::new(); MeshLane::COUNT];
        self.send_ack(generation, packets)
    }

    /// Answer a marker with the acknowledgement carrying the confirm value
    /// under the new receive-direction MAC key (D-20 step 2, P3).
    fn send_ack(
        &mut self,
        generation: u32,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        // The confirm is made under the new receive-direction MAC key: sealing
        // the ACK under the other direction's keys proves nothing about the
        // new ones (D-20 step 2, P3).
        let confirm = self.recv_keys[MeshLane::Control as usize].rekey_confirm(generation);
        let ack = match self.send_direction {
            Direction::ClientToServer => msg::Msg::Trekey {
                kind: msg::REKEY_ACK,
                generation,
                confirm,
            },
            Direction::ServerToClient => msg::Msg::Rrekey {
                kind: msg::REKEY_ACK,
                generation,
                confirm,
            },
        };
        self.send_control(&ack, packets)
    }

    /// Verify an acknowledgement: generation, then the confirm value under the
    /// new send keys; a valid one zeroizes the old keys and returns this end's
    /// own-direction state to idle (D-20 step 3, WR-01).
    fn handle_ack(
        &mut self,
        generation: u32,
        confirm: &[u8; 32],
    ) -> core::result::Result<(), Closed> {
        // A wrong generation, an ACK with no marker outstanding, or a failed
        // confirm closes the connection; a valid one zeroizes the old keys
        // (D-20 step 3, P3).
        if generation != self.generation
            || self.send.deadline().is_none()
            || !self.send.verify_confirm(generation, confirm)
        {
            self.fail();
            return Err(Closed);
        }
        self.send.zeroize_superseded();
        self.send.clear_deadline();
        self.peer_ack_generation = generation;
        // This direction's cutover is complete: return to idle so a later
        // threshold crossing starts another exchange (WR-01). A pending slot
        // of the other direction may still be held until the peer's marker
        // arrives; `rekey_due` and the `Tauth` arm guard against overlapping.
        self.rekey.ready = false;
        self.rekey.request_sent = false;
        self.rekey.active = false;
        self.rekey.phase = ExPhase::Idle;
        self.rekey.drain_started_ms = None;
        Ok(())
    }

    /// The direction this end receives in.
    fn recv_direction(&self) -> Direction {
        match self.send_direction {
            Direction::ClientToServer => Direction::ServerToClient,
            Direction::ServerToClient => Direction::ClientToServer,
        }
    }

    /// The type and tag a control message from this end carries.
    fn control_type_tag(&self) -> (u8, u16) {
        match self.send_direction {
            Direction::ClientToServer => (wire::TREKEY, REKEY_TAG),
            Direction::ServerToClient => (wire::RREKEY, REKEY_TAG),
        }
    }

    /// Encode, absorb and seal one exchange message, appending its packet.
    ///
    /// The transcript and the sealed packet use the same exact-count body.
    fn send_exchange(
        &mut self,
        typ: u8,
        tag: u16,
        message: &msg::Msg,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        let mut body = Vec::new();
        if msg::encode_body(message, &mut body).is_err() {
            self.fail();
            return Err(Closed);
        }
        let frame = match exchange_frame(typ, tag, message) {
            Ok(frame) => frame,
            Err(_) => {
                self.fail();
                return Err(Closed);
            }
        };
        self.absorb_frame(&frame);
        let packet =
            self.send
                .seal_single(MeshLane::Control, typ, tag, [0u8; 8], &Exts::default(), &body, None)?;
        packets.push(packet);
        Ok(())
    }

    /// Encode and seal one control message (`REQUEST`, `MARKER` or `ACK`).
    fn send_control(
        &mut self,
        message: &msg::Msg,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        let mut body = Vec::new();
        if msg::encode_body(message, &mut body).is_err() {
            self.fail();
            return Err(Closed);
        }
        let (typ, tag) = self.control_type_tag();
        let packet =
            self.send
                .seal_single(MeshLane::Control, typ, tag, [0u8; 8], &Exts::default(), &body, None)?;
        packets.push(packet);
        Ok(())
    }

    /// Absorb one frame into the running re-key transcript.
    fn absorb_frame(&mut self, frame: &[u8]) {
        if let Some(transcript) = &mut self.rekey.transcript {
            transcript.absorb(frame);
        }
    }

    /// Absorb a received exchange message in its unpadded standard form (P2).
    fn absorb_exchange_incoming(
        &mut self,
        typ: u8,
        tag: u16,
        message: &msg::Msg,
    ) -> core::result::Result<(), Closed> {
        let frame = match exchange_frame(typ, tag, message) {
            Ok(frame) => frame,
            Err(_) => {
                self.fail();
                return Err(Closed);
            }
        };
        self.absorb_frame(&frame);
        Ok(())
    }

    /// Run one step of the in-band exchange on whichever side this end is.
    fn exchange_incoming(
        &mut self,
        message: &msg::Msg,
        exchange: &mut dyn SessionExchange,
        now: u64,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        match self.send_direction {
            Direction::ClientToServer => self.client_exchange_incoming(message, exchange, now, packets),
            Direction::ServerToClient => self.server_exchange_incoming(message, exchange, now, packets),
        }
    }

    /// The client half of the in-band exchange (D-18, Pattern 4).
    fn client_exchange_incoming(
        &mut self,
        message: &msg::Msg,
        exchange: &mut dyn SessionExchange,
        now: u64,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        match (self.rekey.phase, message) {
            (ExPhase::AwaitingRauth, msg::Msg::Rauth { .. }) => {
                self.absorb_exchange_incoming(wire::RAUTH, REKEY_EXCHANGE_TAG, message)?;
                let mut out = Vec::new();
                match exchange.step(&[], &mut out) {
                    Ok(ExchangeStep::Done(secret)) => self.rekey.secret = Some(secret),
                    Ok(ExchangeStep::Continue) => {}
                    Err(_) => {
                        self.fail();
                        return Err(Closed);
                    }
                }
                let twrite = msg::Msg::Twrite {
                    fid: REKEY_AFID,
                    offset: 0,
                    data: out,
                };
                self.send_exchange(wire::TWRITE, REKEY_EXCHANGE_TAG, &twrite, packets)?;
                self.rekey.phase = ExPhase::AwaitingRwrite;
                Ok(())
            }
            (ExPhase::AwaitingRwrite, msg::Msg::Rwrite { .. }) => {
                self.absorb_exchange_incoming(wire::RWRITE, REKEY_EXCHANGE_TAG, message)?;
                let tread = msg::Msg::Tread {
                    fid: REKEY_AFID,
                    offset: 0,
                    count: 65536,
                };
                self.send_exchange(wire::TREAD, REKEY_EXCHANGE_TAG, &tread, packets)?;
                self.rekey.phase = ExPhase::AwaitingRread;
                Ok(())
            }
            (ExPhase::AwaitingRread, msg::Msg::Rread { data }) => {
                self.absorb_exchange_incoming(wire::RREAD, REKEY_EXCHANGE_TAG, message)?;
                if self.rekey.secret.is_none() {
                    let mut out = Vec::new();
                    match exchange.step(data, &mut out) {
                        Ok(ExchangeStep::Done(secret)) => self.rekey.secret = Some(secret),
                        Ok(ExchangeStep::Continue) => {
                            let twrite = msg::Msg::Twrite {
                                fid: REKEY_AFID,
                                offset: 0,
                                data: out,
                            };
                            self.send_exchange(wire::TWRITE, REKEY_EXCHANGE_TAG, &twrite, packets)?;
                            self.rekey.phase = ExPhase::AwaitingRwrite;
                            return Ok(());
                        }
                        Err(_) => {
                            self.fail();
                            return Err(Closed);
                        }
                    }
                }
                self.finish_exchange(now)
            }
            _ => {
                self.fail();
                Err(Closed)
            }
        }
    }

    /// The server half of the in-band exchange (D-18, Pattern 4).
    fn server_exchange_incoming(
        &mut self,
        message: &msg::Msg,
        exchange: &mut dyn SessionExchange,
        now: u64,
        packets: &mut Vec<Vec<u8>>,
    ) -> core::result::Result<(), Closed> {
        match (self.rekey.phase, message) {
            (ExPhase::Idle, msg::Msg::Tauth { afid, .. }) => {
                // P9: the in-band Tauth names the reserved afid.  The router
                // already checked it; the arm checks again so the exchange
                // cannot advance on a wrong fid whatever the caller passed.
                if *afid != REKEY_AFID {
                    self.fail();
                    return Err(Closed);
                }
                // A previous generation's pending keys must be fully taken
                // before another exchange starts: two generations in flight for
                // one direction is the overlap D-20 forbids (WR-01).
                if self.rekey.pending[0].is_some() || self.rekey.pending[1].is_some() {
                    self.fail();
                    return Err(Closed);
                }
                self.rekey.start(&self.transcript);
                self.absorb_exchange_incoming(wire::TAUTH, REKEY_EXCHANGE_TAG, message)?;
                let rauth = msg::Msg::Rauth {
                    aqid: Qid {
                        path: 0,
                        vers: 0,
                        typ: 0,
                    },
                };
                self.send_exchange(wire::RAUTH, REKEY_EXCHANGE_TAG, &rauth, packets)?;
                self.rekey.phase = ExPhase::AwaitingTwrite;
                Ok(())
            }
            (ExPhase::AwaitingTwrite, msg::Msg::Twrite { fid, data, .. }) => {
                if *fid != REKEY_AFID {
                    self.fail();
                    return Err(Closed);
                }
                self.absorb_exchange_incoming(wire::TWRITE, REKEY_EXCHANGE_TAG, message)?;
                let mut out = Vec::new();
                let step = match exchange.step(data, &mut out) {
                    Ok(step) => step,
                    Err(_) => {
                        self.fail();
                        return Err(Closed);
                    }
                };
                self.rekey.out = out;
                if let ExchangeStep::Done(secret) = step {
                    self.rekey.secret = Some(secret);
                }
                let rwrite = msg::Msg::Rwrite {
                    count: data.len() as u32,
                };
                self.send_exchange(wire::RWRITE, REKEY_EXCHANGE_TAG, &rwrite, packets)?;
                if self.rekey.secret.is_some() {
                    self.rekey.phase = ExPhase::AwaitingTread;
                }
                Ok(())
            }
            (ExPhase::AwaitingTread, msg::Msg::Tread { fid, .. }) => {
                if *fid != REKEY_AFID {
                    self.fail();
                    return Err(Closed);
                }
                self.absorb_exchange_incoming(wire::TREAD, REKEY_EXCHANGE_TAG, message)?;
                let data = core::mem::take(&mut self.rekey.out);
                let rread = msg::Msg::Rread { data };
                self.send_exchange(wire::RREAD, REKEY_EXCHANGE_TAG, &rread, packets)?;
                self.finish_exchange(now)
            }
            _ => {
                self.fail();
                Err(Closed)
            }
        }
    }

    /// Derive generation `g + 1` from the seam's secret and the chained
    /// transcript, and hold the keys as pending (D-18, Pattern 4 step 2).
    fn finish_exchange(&mut self, now: u64) -> core::result::Result<(), Closed> {
        let Some(secret) = self.rekey.secret.take() else {
            self.fail();
            return Err(Closed);
        };
        let Some(transcript) = self.rekey.transcript.take() else {
            self.fail();
            return Err(Closed);
        };
        let hash = transcript.hash();
        let next = self.generation.saturating_add(1);
        let keys = lane::derive_lanes(&secret, &hash, next);
        self.rekey.pending[0] = Some(keys.c2s);
        self.rekey.pending[1] = Some(keys.s2c);
        self.generation = next;
        self.transcript = hash;
        self.rekey.ready = true;
        self.rekey.own_marker_sent = false;
        self.rekey.active = false;
        self.rekey.drain_started_ms = None;
        self.rekey.phase = ExPhase::Done;
        if self.config.features & FEAT_SACK_NACK != 0 {
            self.send.set_bulk_paused(true);
            self.rekey.drain_started_ms = Some(now);
        }
        Ok(())
    }

    /// Check a stored acknowledgement deadline and close if it passed.
    ///
    /// A deadline only fires when something calls in: whoever owns the
    /// connection must call [`Session::poll`] periodically (F4, D-20 step 4).
    pub fn poll(&mut self, now: u64) -> core::result::Result<(), Closed> {
        if !self.authenticated {
            return Err(Closed);
        }
        if self.send.is_closed() {
            // The session finishes the zeroization of a self-closed send half
            // (WR-02).
            self.fail();
            return Err(Closed);
        }
        if self.deadline_expired(now) {
            self.fail();
            return Err(Closed);
        }
        Ok(())
    }
}

fn ingress_reject(
    stage: IngressStage,
    generation: u32,
    lane: MeshLane,
    sequence: Option<u64>,
) -> IngressReject {
    let reject = IngressReject::new(stage, generation, lane);
    match sequence {
        Some(sequence) => reject.with_sequence(sequence),
        None => reject,
    }
}

/// The standard 9P2000 frame the re-key transcript absorbs (DECISION P2).
///
/// `size[4] type[1] tag[2]` followed by the exact-count standard body.
fn exchange_frame(typ: u8, tag: u16, message: &msg::Msg) -> crate::Result<Vec<u8>> {
    let mut body = Vec::new();
    msg::encode_body(message, &mut body)?;
    let total = 7 + body.len();
    let size =
        u32::try_from(total).map_err(|_| "chan: exchange frame exceeds the 32-bit size field")?;
    let mut frame = Vec::with_capacity(total);
    frame.extend_from_slice(&size.to_le_bytes());
    frame.push(typ);
    frame.extend_from_slice(&tag.to_le_bytes());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// One data page is `PAGE_LEN` bytes, which is exactly this many ChaCha20
/// 64-byte blocks (P5).
const PAGE_BLOCKS: usize = PAGE_LEN / 64;

/// Encrypt (or decrypt) one body under `keys` at sequence `seq` (P5).
///
/// Parameters encrypt from block counter 0; data page `i` from `1 + 64 * i`,
/// so one page decrypts on its own.  Decryption is the same XOR.
fn crypt_body(keys: &LaneKeys, seq: u64, typ: u8, body: &mut [u8]) -> crate::Result<()> {
    let Some(layout) = msg::data_layout(typ, body) else {
        return keys
            .keystream(seq, 0, body)
            .map_err(|_| "chan: keystream counter overflow");
    };
    let params_len = layout.params_len.min(body.len());
    if params_len > 0 {
        keys.keystream(seq, 0, &mut body[..params_len])
            .map_err(|_| "chan: keystream counter overflow")?;
    }
    let mut offset = params_len;
    let mut page = 0usize;
    while offset < body.len() {
        let end = offset.saturating_add(PAGE_LEN).min(body.len());
        let counter = 1 + (PAGE_BLOCKS * page) as u32;
        keys.keystream(seq, counter, &mut body[offset..end])
            .map_err(|_| "chan: keystream counter overflow")?;
        offset = end;
        page += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Single-packet tracer helpers.
// ---------------------------------------------------------------------------

/// Seal one Control-lane packet: header, Header MAC, encrypted body,
/// Payload MAC (RFC §4.2, P5).
///
/// The tracer's thin path beside [`Session`]: it holds a `DirectionKeys` and
/// no session state, and always uses lane Control's derivation.
pub fn seal_packet(
    keys: &DirectionKeys,
    seq: u64,
    typ: u8,
    tag: u16,
    fid_handle: [u8; 8],
    body: &[u8],
) -> crate::Result<Vec<u8>> {
    let lane_keys = LaneKeys::from_direction(keys.clone());
    let size = packet_len(0, body.len(), u32::MAX)? as usize;
    let has_payload = !body.is_empty();
    let mut header = Header {
        size: size as u32,
        typ,
        tag,
        flags: 0,
        fid_handle,
        seq,
        ext_mask: 0,
        ext_len: 0,
    };
    if has_payload {
        header.flags |= wire::FrameFlags::HAS_PAYLOAD;
        if msg::page_aligned(typ, body, &Exts::default()) {
            header.flags |= wire::FrameFlags::PAGE_ALIGNED;
        }
    }
    let ct_start = HEADER_LEN + HEADER_MAC_LEN;
    let body_end = ct_start + body.len();
    let mut packet = alloc::vec![0u8; size];
    header.encode((&mut packet[..HEADER_LEN]).try_into().expect("the header slice is 28 bytes"));
    let header_mac = lane_keys.header_mac(&packet[..HEADER_LEN]);
    packet[HEADER_LEN..ct_start].copy_from_slice(&header_mac);
    packet[ct_start..body_end].copy_from_slice(body);
    crypt_body(&lane_keys, seq, typ, &mut packet[ct_start..body_end])?;
    if has_payload {
        let payload_mac = lane_keys.payload_mac(&packet[..body_end]);
        packet[body_end..size].copy_from_slice(&payload_mac);
    }
    Ok(packet)
}

/// Open one Control-lane packet: bounds, Header MAC, header rules, sequence,
/// Payload MAC and then decrypt (RFC §4.4, P5).
pub fn open_packet(
    keys: &DirectionKeys,
    expected_seq: u64,
    msize: u32,
    packet: &[u8],
) -> crate::Result<(u8, u16, [u8; 8], Vec<u8>)> {
    let lane_keys = LaneKeys::from_direction(keys.clone());
    let mut buf = packet.to_vec();
    let unverified = Unverified::new(&mut buf, msize)?;
    let size = unverified.len();
    let header = Header::decode(
        (&buf[..HEADER_LEN]).try_into().expect("the header slice is exactly HEADER_LEN bytes"),
    );
    let hdr_end = HEADER_LEN + header.ext_len as usize;
    let ct_start = hdr_end + HEADER_MAC_LEN;
    if size < ct_start {
        return Err("chan: packet below its header MAC");
    }
    let header_mac: [u8; HEADER_MAC_LEN] = buf[hdr_end..ct_start]
        .try_into()
        .expect("the header MAC slice is exactly 16 bytes");
    lane_keys
        .verify_header_mac(&buf[..hdr_end], &header_mac)
        .map_err(|_| "chan: Header MAC does not verify")?;
    if header.seq != expected_seq {
        return Err("chan: unexpected sequence number");
    }
    check_header_with_features(&header, size, 0)?;
    let has_payload = wire::FrameFlags::has_payload(header.flags);
    let body_end = if has_payload {
        size.checked_sub(PAYLOAD_MAC_LEN).ok_or("chan: payload frame below its MAC")?
    } else {
        ct_start
    };
    if body_end < ct_start {
        return Err("chan: packet below its structural length");
    }
    if has_payload {
        let payload_mac: [u8; PAYLOAD_MAC_LEN] = buf[body_end..size]
            .try_into()
            .expect("the payload MAC slice is exactly 32 bytes");
        lane_keys
            .verify_payload_mac(&buf[..body_end], &payload_mac)
            .map_err(|_| "chan: Payload MAC does not verify")?;
    }
    crypt_body(&lane_keys, header.seq, header.typ, &mut buf[ct_start..body_end])?;
    let extensions = tlv::parse(header.ext_mask, &buf[HEADER_LEN..hdr_end])?;
    if extensions.bulk_layout.is_some() || !msg::layout_matches(&header, body_end - ct_start, &extensions) {
        return Err("chan: invalid data layout flag");
    }
    let verified = Verified::new_verified(header, &buf, false, None)?;
    Ok((header.typ, header.tag, header.fid_handle, verified.body().to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::{FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_SACK_NACK};

    fn config_with(features: FeatureMask, datagram_mesh: bool) -> TransportConfig {
        let mut config = TransportConfig::new(DEFAULT_MSIZE, datagram_mesh);
        config.features = features;
        config
    }

    #[test]
    fn transport_config_rejects_multipath_without_datagram() {
        let mp = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH;
        assert!(config_with(mp, false).validate().is_err());
        assert!(config_with(mp, true).validate().is_ok());
        assert!(config_with(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK, false).validate().is_ok());
    }

    #[test]
    fn session_construction_rejects_tcp_multipath() {
        let key = Key::from_bytes([0x11; 32]);
        let mp = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH;

        let mut checked = Handshake::new(Role::Client, config_with(mp, false));
        assert!(checked.finish_checked(key.clone()).is_err());

        let mut legacy = Handshake::new(Role::Client, config_with(mp, false));
        let stripped = legacy.finish(key.clone());
        assert_eq!(stripped.features() & FEAT_MULTIPATH, 0);
        assert!(!stripped.datagram_mesh());

        let mut datagram = Handshake::new(Role::Client, config_with(mp, true));
        let accepted = datagram.finish_checked(key.clone()).expect("datagram multipath");
        assert_eq!(accepted.features(), mp);
        assert!(accepted.datagram_mesh());

        let mut legacy_session =
            Handshake::new(Role::Client, config_with(0, false)).finish(key.clone());
        assert_eq!(
            legacy_session.set_features_checked(mp),
            Err("chan: multipath requires explicit datagram transport")
        );
        legacy_session.set_features(mp);
        assert_eq!(legacy_session.features() & FEAT_MULTIPATH, 0);

        let mut datagram_session = Handshake::new(Role::Client, config_with(0, true)).finish(key);
        assert_eq!(datagram_session.set_features_checked(mp), Ok(mp));
    }
}
