//! The 9P2000 message set and its codec: `convM2S.c` and `convS2M.c`
//! (libc/9sys) in safe Rust, pinned against them as compiled.
//!
//! Every message is a head of seven bytes — its size, its type and its
//! tag — and what its type says, in [`Msg`]: the whole of stat(5)'s
//! `Fcall`, both ways, under the numbers of [`Type`].  Nothing here talks
//! to a file: [`Msg::decode`] turns bytes into a message and
//! [`Msg::encode_into`] a message into bytes; [`super::frame`] finds one
//! message's bytes in a stream; [`super::serve`] answers them.
//!
//! The rules are the donor's, and no more — there are no syntactic checks:
//!
//! * A message decodes when its fields fit the buffer, it holds no more
//!   than [`MAX_WELEM`] names or qids, and its size field counts exactly
//!   the bytes its fields took.  [`Msg::decode`] answers with that size:
//!   the bytes the message took, which may leave bytes after it.
//! * A string is its bytes: a 16-bit length and as many bytes, whatever
//!   they are.  (A C string of the donor's stops at a zero byte inside;
//!   a message here keeps every byte the wire carried.)
//! * What the wire cannot say is refused, not written.  A string longer
//!   than [`MAX_STRING`] bytes the donor writes with its length cut to
//!   sixteen bits — a message it cannot read back — and the same for a
//!   stat record ([`super::Stat`]); here neither encodes.

use std::fmt;

/// `VERSION9P`: what a version exchange answers.
pub const VERSION: &[u8] = b"9P2000";

/// The local unsealed extended dialect: classic Tversion, then the
/// 9P2000.aead envelope layout without MACs or encryption.
pub const VERSION_EXTENDED: &[u8] = b"9P2000.aead-local";

/// Feature bit: datagram sliding-window Metadata/BulkPage semantics.
pub const FEAT_DATAGRAM_WINDOW: u32 = 1 << 0;
/// Feature bit: reliable BulkPage ACK/NACK and retransmission.
pub const FEAT_SACK_NACK: u32 = 1 << 1;
/// Feature bit: BulkPage route affinity and same-session failover.
pub const FEAT_MULTIPATH: u32 = 1 << 2;
/// Feature bit: `Tfault_event` / `Rfault_ack` subscriptions.
pub const FEAT_RAS_CALLBACKS: u32 = 1 << 3;
/// Feature bit: authority-bound per-response page digest manifests.
pub const FEAT_PAGE_MANIFEST: u32 = 1 << 4;
/// Feature bit: generation-fenced burst writes and durable `Tsync`.
pub const FEAT_BURST_FENCED_WRITES: u32 = 1 << 5;
/// Feature bit: durable operation ID and backend reconciliation.
pub const FEAT_OPERATION_ID: u32 = 1 << 6;
/// Every defined feature bit; unknown bits are ignored during negotiation.
pub const FEAT_KNOWN: u32 = FEAT_DATAGRAM_WINDOW
    | FEAT_SACK_NACK
    | FEAT_MULTIPATH
    | FEAT_RAS_CALLBACKS
    | FEAT_PAGE_MANIFEST
    | FEAT_BURST_FENCED_WRITES
    | FEAT_OPERATION_ID;

/// `Tack`: a standalone BulkPage transport acknowledgement request.
pub const TACK: u8 = 142;
/// `Rack`: a standalone BulkPage transport acknowledgement reply.
pub const RACK: u8 = 143;
/// `Tsync`: a durable whole-FID sync request (spec §7.3).
pub const TSYNC: u8 = 144;
/// `Rsync`: a durable whole-FID sync reply.
pub const RSYNC: u8 = 145;

/// The only accepted `Rlease_ack` client status byte.
pub const LEASE_ACK_ACCEPTED: u8 = 0;

/// The status in an `Rlease_ack` body. Only status 0 is defined accepted.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseAckStatus {
    /// The client drained and purged the revoked ranges.
    Accepted = 0,
}

impl LeaseAckStatus {
    /// Decode a wire client status; nonzero values are invalid.
    pub const fn from_u8(value: u8) -> Option<LeaseAckStatus> {
        match value {
            LEASE_ACK_ACCEPTED => Some(LeaseAckStatus::Accepted),
            _ => None,
        }
    }

    /// The wire byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Validate an `Rlease_ack` client status byte.
pub const fn validate_lease_ack_status(status: u8) -> Result<LeaseAckStatus, &'static str> {
    match LeaseAckStatus::from_u8(status) {
        Some(accepted) => Ok(accepted),
        None => Err("lease: invalid client status"),
    }
}

/// `MAXWELEM`: the names a walk may ask for, and the qids it may answer.
pub const MAX_WELEM: usize = 16;

/// `NOTAG`: the tag of a message that needs none — a version's.
pub const NOTAG: u16 = 0xffff;

/// `NOFID`: no fid — an attach's `afid` when it authenticates with none.
pub const NOFID: u32 = 0xffff_ffff;

/// The active-handle register inside `Tcompound` (RFC §4.3).
pub const FID_CURRENT: u32 = 0xffff_fffe;

/// The fixed length of the local extended envelope header.
pub const EXT_HEADER_LEN: usize = 28;

/// `IOHDRSZ`: the room a read's or a write's head takes over its data.
pub const IO_HDR_SZ: usize = 24;

/// Envelope header plus worst-case extension TLVs and an `Rread` count.
pub const EXT_IO_HDR_SZ: usize = EXT_HEADER_LEN + 16 + 4;

/// `Tstream`/`Rstream` stream flags (RFC §6.3.2).
pub const STREAM_OPEN_READ: u16 = 0x01;
pub const STREAM_OPEN_WRITE: u16 = 0x02;
pub const STREAM_DATA: u16 = 0x04;
pub const STREAM_CREDIT: u16 = 0x08;
pub const STREAM_FIN: u16 = 0x10;

/// The 20-byte `StreamParamBlock` following `fid_handle` in `Tstream`.
pub const STREAM_PARAM_LEN: usize = 20;

/// The 20-byte `stream_id[4] offset[8] count[4] flags[2] reserved[2]` block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamParamBlock {
    pub stream_id: u32,
    pub offset: u64,
    pub count: u32,
    pub flags: u16,
    pub reserved: u16,
}

impl StreamParamBlock {
    pub fn to_bytes(&self) -> [u8; STREAM_PARAM_LEN] {
        let mut out = [0u8; STREAM_PARAM_LEN];
        out[0..4].copy_from_slice(&self.stream_id.to_le_bytes());
        out[4..12].copy_from_slice(&self.offset.to_le_bytes());
        out[12..16].copy_from_slice(&self.count.to_le_bytes());
        out[16..18].copy_from_slice(&self.flags.to_le_bytes());
        out[18..20].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }

    pub fn from_bytes(bytes: &[u8; STREAM_PARAM_LEN]) -> StreamParamBlock {
        StreamParamBlock {
            stream_id: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            offset: u64::from_le_bytes(bytes[4..12].try_into().expect("8")),
            count: u32::from_le_bytes(bytes[12..16].try_into().expect("4")),
            flags: u16::from_le_bytes(bytes[16..18].try_into().expect("2")),
            reserved: u16::from_le_bytes(bytes[18..20].try_into().expect("2")),
        }
    }
}

/// The fixed encrypted `Tfault_event` body length (spec §6.1).
pub const RAS_EVENT_BODY_LEN: usize = 60;
/// The fixed encrypted `Rfault_ack` body length (spec §6.1).
pub const RFAULT_ACK_BODY_LEN: usize = 9;
/// Server callback tags occupy `0x8000..=0xFFFE`.
pub const SERVER_CALLBACK_TAG_FIRST: u16 = 0x8000;
/// The last server callback tag.
pub const SERVER_CALLBACK_TAG_LAST: u16 = 0xFFFE;
/// `pid == u32::MAX` means a non-process-specific event.
#[allow(dead_code)]
pub const RAS_NO_PID: u32 = u32::MAX;
/// `eta_ns == u64::MAX` means the estimate is absent.
#[allow(dead_code)]
pub const RAS_ETA_ABSENT: u64 = u64::MAX;

/// Whether `tag` is a server callback tag (`0x8000..=0xFFFE`).
pub const fn is_server_callback_tag(tag: u16) -> bool {
    tag >= SERVER_CALLBACK_TAG_FIRST && tag <= SERVER_CALLBACK_TAG_LAST
}

/// RAS event kinds (spec §6.1).
#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasEventKind {
    /// Link/NIC degraded.
    LinkDegraded = 1,
    /// Correctable-memory threshold.
    CorrectableMemory = 2,
    /// Thermal/power throttle.
    ThermalPower = 3,
    /// Task migration.
    TaskMigration = 4,
    /// Sticky writeback error.
    WritebackError = 5,
}

impl RasEventKind {
    /// Decode a wire kind.
    pub const fn from_u16(value: u16) -> Option<RasEventKind> {
        match value {
            1 => Some(RasEventKind::LinkDegraded),
            2 => Some(RasEventKind::CorrectableMemory),
            3 => Some(RasEventKind::ThermalPower),
            4 => Some(RasEventKind::TaskMigration),
            5 => Some(RasEventKind::WritebackError),
            _ => None,
        }
    }

    /// The wire value.
    pub const fn as_u16(self) -> u16 {
        self as u16
    }
}

/// RAS severities (spec §6.1).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasSeverity {
    /// Informational.
    Info = 0,
    /// Warning.
    Warning = 1,
    /// Critical.
    Critical = 2,
    /// Fatal.
    Fatal = 3,
}

impl RasSeverity {
    /// Decode a wire severity.
    pub const fn from_u8(value: u8) -> Option<RasSeverity> {
        match value {
            0 => Some(RasSeverity::Info),
            1 => Some(RasSeverity::Warning),
            2 => Some(RasSeverity::Critical),
            3 => Some(RasSeverity::Fatal),
            _ => None,
        }
    }

    /// The wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// One decoded `Tfault_event` body (60 bytes, spec §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasEvent {
    /// Event kind.
    pub event_kind: RasEventKind,
    /// Severity.
    pub severity: RasSeverity,
    /// Affected resource id.
    pub affected_id: u32,
    /// Authenticated source node id.
    pub source_node_id: [u8; 16],
    /// Monotonic sequence within the source boot and subscription epoch.
    pub event_seq: u64,
    /// Informational Unix-epoch wall-clock nanoseconds, or 0.
    pub timestamp_ns: u64,
    /// Relative estimate from emission, or `u64::MAX` when absent.
    pub eta_ns: u64,
    /// Process id, or `u32::MAX` for non-process-specific events.
    pub pid: u32,
    /// Process generation (must be 0 when `pid == u32::MAX`).
    pub proc_gen: u64,
}

impl RasEvent {
    /// Validate the cross-field invariant the wire cannot encode in its types.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.pid == u32::MAX && self.proc_gen != 0 {
            return Err("ras: non-process event carries a process generation");
        }
        Ok(())
    }

    /// Encode the exact 60-byte encrypted body.
    pub fn encode(&self) -> [u8; RAS_EVENT_BODY_LEN] {
        let mut out = [0u8; RAS_EVENT_BODY_LEN];
        out[0..2].copy_from_slice(&self.event_kind.as_u16().to_le_bytes());
        out[2] = self.severity.as_u8();
        out[3] = 0;
        out[4..8].copy_from_slice(&self.affected_id.to_le_bytes());
        out[8..24].copy_from_slice(&self.source_node_id);
        out[24..32].copy_from_slice(&self.event_seq.to_le_bytes());
        out[32..40].copy_from_slice(&self.timestamp_ns.to_le_bytes());
        out[40..48].copy_from_slice(&self.eta_ns.to_le_bytes());
        out[48..52].copy_from_slice(&self.pid.to_le_bytes());
        out[52..60].copy_from_slice(&self.proc_gen.to_le_bytes());
        out
    }

    /// Decode and validate an exact 60-byte body.
    pub fn decode(body: &[u8]) -> Result<RasEvent, &'static str> {
        let bytes: &[u8; RAS_EVENT_BODY_LEN] =
            body.try_into().map_err(|_| "ras: event body is not 60 bytes")?;
        let kind_raw = u16::from_le_bytes(bytes[0..2].try_into().expect("2"));
        let event_kind = RasEventKind::from_u16(kind_raw).ok_or("ras: invalid event kind")?;
        let severity = RasSeverity::from_u8(bytes[2]).ok_or("ras: invalid severity")?;
        if bytes[3] != 0 {
            return Err("ras: reserved event byte is nonzero");
        }
        let pid = u32::from_le_bytes(bytes[48..52].try_into().expect("4"));
        let proc_gen = u64::from_le_bytes(bytes[52..60].try_into().expect("8"));
        if pid == u32::MAX && proc_gen != 0 {
            return Err("ras: non-process event carries a process generation");
        }
        Ok(RasEvent {
            event_kind,
            severity,
            affected_id: u32::from_le_bytes(bytes[4..8].try_into().expect("4")),
            source_node_id: bytes[8..24].try_into().expect("16"),
            event_seq: u64::from_le_bytes(bytes[24..32].try_into().expect("8")),
            timestamp_ns: u64::from_le_bytes(bytes[32..40].try_into().expect("8")),
            eta_ns: u64::from_le_bytes(bytes[40..48].try_into().expect("8")),
            pid,
            proc_gen,
        })
    }
}

/// The status in an `Rfault_ack` body (spec §6.1).
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasAckStatus {
    /// Accepted, including a duplicate.
    Accepted = 0,
    /// Invalid event.
    Invalid = 1,
    /// Stale sequence.
    Stale = 2,
}

impl RasAckStatus {
    /// Decode a wire status.
    pub const fn from_u8(value: u8) -> Option<RasAckStatus> {
        match value {
            0 => Some(RasAckStatus::Accepted),
            1 => Some(RasAckStatus::Invalid),
            2 => Some(RasAckStatus::Stale),
            _ => None,
        }
    }

    /// The wire value.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// One decoded `Rfault_ack` body (9 bytes, spec §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RasAck {
    /// Acknowledged event sequence.
    pub event_seq: u64,
    /// Validation status.
    pub status: RasAckStatus,
}

impl RasAck {
    /// Encode the exact 9-byte body.
    pub fn encode(&self) -> [u8; RFAULT_ACK_BODY_LEN] {
        let mut out = [0u8; RFAULT_ACK_BODY_LEN];
        out[0..8].copy_from_slice(&self.event_seq.to_le_bytes());
        out[8] = self.status.as_u8();
        out
    }

    /// Decode an exact 9-byte body.
    pub fn decode(body: &[u8]) -> Result<RasAck, &'static str> {
        let bytes: &[u8; RFAULT_ACK_BODY_LEN] =
            body.try_into().map_err(|_| "ras: ack body is not 9 bytes")?;
        let status = RasAckStatus::from_u8(bytes[8]).ok_or("ras: invalid ack status")?;
        Ok(RasAck {
            event_seq: u64::from_le_bytes(bytes[0..8].try_into().expect("8")),
            status,
        })
    }
}

/// The volatility class carried by `EXT_QID_VOLATILITY` (D-27).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VolatilityClass {
    Immutable = 0x20,
    Leased = 0x40,
    Volatile = 0x80,
}

impl VolatilityClass {
    pub fn from_byte(byte: u8) -> Option<VolatilityClass> {
        match byte {
            0x20 => Some(VolatilityClass::Immutable),
            0x40 => Some(VolatilityClass::Leased),
            0x80 => Some(VolatilityClass::Volatile),
            _ => None,
        }
    }

    pub fn as_byte(self) -> u8 {
        self as u8
    }
}

impl Default for VolatilityClass {
    fn default() -> Self {
        VolatilityClass::Volatile
    }
}

/// The head every message begins with: `size[4] type[1] tag[2]`.
pub const HEADER_LEN: usize = 4 + 1 + 2;

/// The most bytes a 16-bit length can say: a string's.
pub const MAX_STRING: usize = 0xffff;

/// The type of a message: `Tversion` (100) to `Rwstat` (127) in the
/// wire's order, a request on every even number and its reply on the odd
/// one after it.  The donor's 106, `Terror`, is illegal and is not here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Type {
    Tversion = 100,
    Rversion,
    Tauth,
    Rauth,
    Tattach,
    Rattach,
    Rerror = 107,
    Tflush,
    Rflush,
    Twalk,
    Rwalk,
    Topen,
    Ropen,
    Tcreate,
    Rcreate,
    Tread,
    Rread,
    Twrite,
    Rwrite,
    Tclunk,
    Rclunk,
    Tremove,
    Rremove,
    Tstat,
    Rstat,
    Twstat,
    Rwstat,
    Tcompound = 130,
    Rcompound,
    Tstream,
    Rstream,
    TleaseRevoke,
    RleaseAck,
    TfaultEvent = 140,
    RfaultAck,
    Tack = 142,
    Rack,
    Tsync = 144,
    Rsync,
}

impl Type {
    /// The type of the byte `n`: `None` for every number in the registry.
    pub fn from_u8(n: u8) -> Option<Type> {
        Some(match n {
            100 => Type::Tversion,
            101 => Type::Rversion,
            102 => Type::Tauth,
            103 => Type::Rauth,
            104 => Type::Tattach,
            105 => Type::Rattach,
            // 106 is Terror, which no one sends.
            107 => Type::Rerror,
            108 => Type::Tflush,
            109 => Type::Rflush,
            110 => Type::Twalk,
            111 => Type::Rwalk,
            112 => Type::Topen,
            113 => Type::Ropen,
            114 => Type::Tcreate,
            115 => Type::Rcreate,
            116 => Type::Tread,
            117 => Type::Rread,
            118 => Type::Twrite,
            119 => Type::Rwrite,
            120 => Type::Tclunk,
            121 => Type::Rclunk,
            122 => Type::Tremove,
            123 => Type::Rremove,
            124 => Type::Tstat,
            125 => Type::Rstat,
            126 => Type::Twstat,
            127 => Type::Rwstat,
            130 => Type::Tcompound,
            131 => Type::Rcompound,
            132 => Type::Tstream,
            133 => Type::Rstream,
            134 => Type::TleaseRevoke,
            135 => Type::RleaseAck,
            140 => Type::TfaultEvent,
            141 => Type::RfaultAck,
            TACK => Type::Tack,
            RACK => Type::Rack,
            TSYNC => Type::Tsync,
            RSYNC => Type::Rsync,
            _ => return None,
        })
    }

    /// The type's number on the wire.
    pub fn number(self) -> u8 {
        self as u8
    }

    /// Whether a client sends this type and a server answers it.
    pub fn is_request(self) -> bool {
        self.number() % 2 == 0
    }

    /// The type that answers this one — the number after it, as the
    /// donor's `respond` writes `ifcall.type + 1`.  `None` for a reply.
    pub fn reply(self) -> Option<Type> {
        self.is_request().then(|| Type::from_u8(self.number() + 1)).flatten()
    }

    /// The type's name as the protocol's headers spell it.
    pub fn name(self) -> &'static str {
        match self {
            Type::Tversion => "Tversion",
            Type::Rversion => "Rversion",
            Type::Tauth => "Tauth",
            Type::Rauth => "Rauth",
            Type::Tattach => "Tattach",
            Type::Rattach => "Rattach",
            Type::Rerror => "Rerror",
            Type::Tflush => "Tflush",
            Type::Rflush => "Rflush",
            Type::Twalk => "Twalk",
            Type::Rwalk => "Rwalk",
            Type::Topen => "Topen",
            Type::Ropen => "Ropen",
            Type::Tcreate => "Tcreate",
            Type::Rcreate => "Rcreate",
            Type::Tread => "Tread",
            Type::Rread => "Rread",
            Type::Twrite => "Twrite",
            Type::Rwrite => "Rwrite",
            Type::Tclunk => "Tclunk",
            Type::Rclunk => "Rclunk",
            Type::Tremove => "Tremove",
            Type::Rremove => "Rremove",
            Type::Tstat => "Tstat",
            Type::Rstat => "Rstat",
            Type::Twstat => "Twstat",
            Type::Rwstat => "Rwstat",
            Type::Tcompound => "Tcompound",
            Type::Rcompound => "Rcompound",
            Type::Tstream => "Tstream",
            Type::Rstream => "Rstream",
            Type::TleaseRevoke => "Tlease_revoke",
            Type::RleaseAck => "Rlease_ack",
            Type::TfaultEvent => "Tfault_event",
            Type::RfaultAck => "Rfault_ack",
            Type::Tack => "Tack",
            Type::Rack => "Rack",
            Type::Tsync => "Tsync",
            Type::Rsync => "Rsync",
        }
    }

    /// Whether `NOTAG` is legal for this type under the negotiated feature mask.
    pub fn notag_legal_for(self, feature_mask: u32) -> bool {
        notag_legal_for(self, feature_mask)
    }

    /// Validate the tag rules for this type under the negotiated feature mask.
    pub fn validate_tag(self, tag: u16, feature_mask: u32) -> Result<(), &'static str> {
        validate_tag(self, tag, feature_mask)
    }
}

/// Whether `NOTAG` is legal for `kind` under the negotiated feature mask.
pub fn notag_legal_for(kind: Type, feature_mask: u32) -> bool {
    matches!(
        kind,
        Type::Tversion
            | Type::Rversion
            | Type::Tauth
            | Type::Rauth
            | Type::Tread
            | Type::Rread
            | Type::Twrite
            | Type::Rwrite
            | Type::Tcompound
            | Type::Rcompound
            | Type::Tstream
            | Type::Rstream
    ) || (matches!(kind, Type::Tack | Type::Rack) && feature_mask & FEAT_SACK_NACK != 0)
}

/// Validate a message's tag against the negotiated feature mask.
pub fn validate_tag(kind: Type, tag: u16, feature_mask: u32) -> Result<(), &'static str> {
    if matches!(kind, Type::Tack | Type::Rack) {
        if feature_mask & FEAT_SACK_NACK == 0 {
            return Err("tack/rack requires FEAT_SACK_NACK");
        }
        if tag != NOTAG {
            return Err("tack/rack requires NOTAG");
        }
        return Ok(());
    }
    if matches!(kind, Type::Tsync | Type::Rsync) {
        if feature_mask & FEAT_BURST_FENCED_WRITES == 0 {
            return Err("tsync/rsync requires FEAT_BURST_FENCED_WRITES");
        }
        if tag == NOTAG {
            return Err("tsync/rsync requires an ordinary tag");
        }
        return Ok(());
    }
    if tag == NOTAG && !notag_legal_for(kind, feature_mask) {
        return Err("NOTAG is not legal for this opcode");
    }
    Ok(())
}

impl fmt::Display for Type {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A qid — `stat(5)`'s: the kind of file, its version and its path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Qid {
    /// The type bits, or'd: one of the `QT…` kinds and `QTDIR`.
    pub r#type: u8,
    /// The version: what a server changes when the file changes.
    pub vers: u32,
    /// The path: the file's number at its server.
    pub path: u64,
}

impl Qid {
    /// `QTFILE`: a plain file.
    pub const QTFILE: u8 = 0x00;
    /// `QTAPPEND`: an append-only file.
    pub const QTAPPEND: u8 = 0x40;
    /// `QTEXCL`: a file open by one at a time.
    pub const QTEXCL: u8 = 0x20;
    /// `QTMOUNT`: a mounted channel.
    pub const QTMOUNT: u8 = 0x10;
    /// `QTAUTH`: an authentication file.
    pub const QTAUTH: u8 = 0x08;
    /// `QTTMP`: a file not backed up.
    pub const QTTMP: u8 = 0x04;
    /// `QTDIR`: a directory.
    pub const QTDIR: u8 = 0x80;

    /// A qid of the given parts.
    pub const fn new(r#type: u8, vers: u32, path: u64) -> Qid {
        Qid { r#type, vers, path }
    }

    /// Whether `QTDIR` is among the type bits.
    pub const fn is_dir(self) -> bool {
        self.r#type & Qid::QTDIR != 0
    }
}

/// One 9P2000 message: a head's tag and the fields of its type, in the
/// wire's order.  A string is a `Vec<u8>` and what the wire carries is
/// counted — a write's data is its `data`'s length, a walk's names its
/// `wname`'s — where the wire counts each before it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Msg {
    Tversion { tag: u16, msize: u32, version: Vec<u8> },
    TversionFeature { tag: u16, msize: u32, version: Vec<u8>, feature_mask: u32 },
    Rversion { tag: u16, msize: u32, version: Vec<u8> },
    RversionEpoch { tag: u16, msize: u32, version: Vec<u8>, epoch: u16 },
    RversionFeature {
        tag: u16,
        msize: u32,
        version: Vec<u8>,
        epoch: u16,
        feature_mask: u32,
    },
    Tauth { tag: u16, afid: u32, uname: Vec<u8>, aname: Vec<u8> },
    Rauth { tag: u16, aqid: Qid },
    Tattach { tag: u16, fid: u32, afid: u32, uname: Vec<u8>, aname: Vec<u8> },
    Rattach { tag: u16, qid: Qid },
    Rerror { tag: u16, ename: Vec<u8> },
    Tflush { tag: u16, oldtag: u16 },
    Rflush { tag: u16 },
    Twalk { tag: u16, fid: u32, newfid: u32, wname: Vec<Vec<u8>> },
    Rwalk { tag: u16, wqid: Vec<Qid> },
    Topen { tag: u16, fid: u32, mode: u8 },
    Ropen { tag: u16, qid: Qid, iounit: u32 },
    Tcreate { tag: u16, fid: u32, name: Vec<u8>, perm: u32, mode: u8 },
    Rcreate { tag: u16, qid: Qid, iounit: u32 },
    Tread { tag: u16, fid: u32, offset: i64, count: u32 },
    Rread { tag: u16, data: Vec<u8> },
    Twrite { tag: u16, fid: u32, offset: i64, data: Vec<u8> },
    Rwrite { tag: u16, count: u32 },
    Tclunk { tag: u16, fid: u32 },
    Rclunk { tag: u16 },
    Tremove { tag: u16, fid: u32 },
    Rremove { tag: u16 },
    Tstat { tag: u16, fid: u32 },
    Rstat { tag: u16, stat: Vec<u8> },
    Twstat { tag: u16, fid: u32, stat: Vec<u8> },
    Rwstat { tag: u16 },
    Tcompound { tag: u16, num_ops: u16, op_stream: Vec<u8> },
    Rcompound { tag: u16, num_completed: u16, status: u16, result_stream: Vec<u8> },
    Tstream {
        tag: u16,
        fid_handle: [u8; 8],
        stream_id: u32,
        offset: u64,
        count: u32,
        flags: u16,
        data: Vec<u8>,
    },
    Rstream { tag: u16, stream_id: u32, chunk_seq: u64, data: Vec<u8> },
    TleaseRevoke {
        tag: u16,
        qid_path: u64,
        lease_gen: u64,
        target_mode: u8,
        num_blocks: u32,
        block_ranges: Vec<u8>,
    },
    RleaseAck { tag: u16, qid_path: u64, lease_gen: u64, client_status: u8 },
    TfaultEvent { tag: u16, event: RasEvent },
    RfaultAck { tag: u16, ack: RasAck },
    Tack { tag: u16 },
    Rack { tag: u16 },
    Tsync { tag: u16, lease_generation: u64 },
    Rsync { tag: u16 },
}

/// The reader's place in a buffer: what `convM2S` keeps in `p` and `ep`.
pub(crate) struct Cursor<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) p: usize,
}

impl<'a> Cursor<'a> {
    /// `n` bytes, or `None` where they would run past the buffer's end.
    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.p.checked_add(n)?;
        let bytes = self.buf.get(self.p..end)?;
        self.p = end;
        Some(bytes)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.take(2)?.try_into().ok()?))
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    /// A 64-bit field as the donor's `vlong`: the wire's bits, signed.
    pub(crate) fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    /// A 64-bit unsigned field.
    pub(crate) fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    /// `gqid`: thirteen bytes.
    pub(crate) fn qid(&mut self) -> Option<Qid> {
        let r#type = self.u8()?;
        let vers = self.u32()?;
        let path = self.i64()? as u64;
        Some(Qid { r#type, vers, path })
    }

    /// `gstring`: a 16-bit length, then as many bytes — moved down over
    /// its length and ended with a zero by the donor, copied here.
    pub(crate) fn string(&mut self) -> Option<Vec<u8>> {
        let n = self.u16()? as usize;
        Some(self.take(n)?.to_vec())
    }
}

/// Where a message is written as its size is found: counted, or put in a
/// buffer of a given room.
pub(crate) enum Target<'a> {
    Count(usize),
    Write { out: &'a mut [u8], p: usize },
}

impl<'a> Target<'a> {
    /// Room for `n` bytes more: `false` where the buffer has none.
    pub(crate) fn room(&mut self, n: usize) -> bool {
        let Self::Write { out, p } = self else {
            if let Self::Count(size) = self {
                let Some(end) = size.checked_add(n) else {
                    return false;
                };
                *size = end;
            }
            return true;
        };
        match p.checked_add(n).filter(|&end| end <= out.len()) {
            Some(end) => {
                *p = end;
                true
            }
            None => false,
        }
    }

    /// `bytes` go where the last room asked for was.
    pub(crate) fn put(&mut self, bytes: &[u8]) {
        if let Self::Write { out, p } = self {
            let start = *p - bytes.len();
            out[start..*p].copy_from_slice(bytes);
        }
    }

    /// How much has been asked for so far.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Count(size) => *size,
            Self::Write { p, .. } => *p,
        }
    }
}

fn put_u8(t: &mut Target<'_>, v: u8) -> Option<()> {
    t.room(1).then(|| t.put(&[v]))
}

pub(crate) fn put_u16(t: &mut Target<'_>, v: u16) -> Option<()> {
    t.room(2).then(|| t.put(&v.to_le_bytes()))
}

pub(crate) fn put_u32(t: &mut Target<'_>, v: u32) -> Option<()> {
    t.room(4).then(|| t.put(&v.to_le_bytes()))
}

pub(crate) fn put_i64(t: &mut Target<'_>, v: i64) -> Option<()> {
    t.room(8).then(|| t.put(&v.to_le_bytes()))
}

pub(crate) fn put_u64(t: &mut Target<'_>, v: u64) -> Option<()> {
    t.room(8).then(|| t.put(&v.to_le_bytes()))
}

/// `pqid`: type[1] vers[4] path[8].
pub(crate) fn put_qid(t: &mut Target<'_>, q: &Qid) -> Option<()> {
    put_u8(t, q.r#type)?;
    put_u32(t, q.vers)?;
    put_i64(t, q.path as i64)
}

/// `pstring`: a 16-bit length and the bytes — refused when the length
/// cannot be said in sixteen bits, where the donor would cut it.
pub(crate) fn put_string(t: &mut Target<'_>, s: &[u8]) -> Option<()> {
    let n = u16::try_from(s.len()).ok()?;
    put_u16(t, n)?;
    t.room(n as usize).then(|| t.put(s))
}

impl Msg {
    /// The message's type.
    pub fn kind(&self) -> Type {
        match self {
            Msg::Tversion { .. } | Msg::TversionFeature { .. } => Type::Tversion,
            Msg::Rversion { .. } | Msg::RversionEpoch { .. } | Msg::RversionFeature { .. } => {
                Type::Rversion
            }
            Msg::Tauth { .. } => Type::Tauth,
            Msg::Rauth { .. } => Type::Rauth,
            Msg::Tattach { .. } => Type::Tattach,
            Msg::Rattach { .. } => Type::Rattach,
            Msg::Rerror { .. } => Type::Rerror,
            Msg::Tflush { .. } => Type::Tflush,
            Msg::Rflush { .. } => Type::Rflush,
            Msg::Twalk { .. } => Type::Twalk,
            Msg::Rwalk { .. } => Type::Rwalk,
            Msg::Topen { .. } => Type::Topen,
            Msg::Ropen { .. } => Type::Ropen,
            Msg::Tcreate { .. } => Type::Tcreate,
            Msg::Rcreate { .. } => Type::Rcreate,
            Msg::Tread { .. } => Type::Tread,
            Msg::Rread { .. } => Type::Rread,
            Msg::Twrite { .. } => Type::Twrite,
            Msg::Rwrite { .. } => Type::Rwrite,
            Msg::Tclunk { .. } => Type::Tclunk,
            Msg::Rclunk { .. } => Type::Rclunk,
            Msg::Tremove { .. } => Type::Tremove,
            Msg::Rremove { .. } => Type::Rremove,
            Msg::Tstat { .. } => Type::Tstat,
            Msg::Rstat { .. } => Type::Rstat,
            Msg::Twstat { .. } => Type::Twstat,
            Msg::Rwstat { .. } => Type::Rwstat,
            Msg::Tcompound { .. } => Type::Tcompound,
            Msg::Rcompound { .. } => Type::Rcompound,
            Msg::Tstream { .. } => Type::Tstream,
            Msg::Rstream { .. } => Type::Rstream,
            Msg::TleaseRevoke { .. } => Type::TleaseRevoke,
            Msg::RleaseAck { .. } => Type::RleaseAck,
            Msg::TfaultEvent { .. } => Type::TfaultEvent,
            Msg::RfaultAck { .. } => Type::RfaultAck,
            Msg::Tack { .. } => Type::Tack,
            Msg::Rack { .. } => Type::Rack,
            Msg::Tsync { .. } => Type::Tsync,
            Msg::Rsync { .. } => Type::Rsync,
        }
    }

    /// Whether `NOTAG` is legal for this message under the negotiated features.
    pub fn notag_legal_for(&self, feature_mask: u32) -> bool {
        notag_legal_for(self.kind(), feature_mask)
    }

    /// Validate this message's tag against the negotiated feature mask.
    pub fn validate_tag(&self, feature_mask: u32) -> Result<(), &'static str> {
        validate_tag(self.kind(), self.tag(), feature_mask)
    }

    /// The message's tag: what ties a reply to its request.
    pub fn tag(&self) -> u16 {
        match self {
            Msg::Tversion { tag, .. }
            | Msg::TversionFeature { tag, .. }
            | Msg::Rversion { tag, .. }
            | Msg::RversionEpoch { tag, .. }
            | Msg::RversionFeature { tag, .. }
            | Msg::Tauth { tag, .. }
            | Msg::Rauth { tag, .. }
            | Msg::Tattach { tag, .. }
            | Msg::Rattach { tag, .. }
            | Msg::Rerror { tag, .. }
            | Msg::Tflush { tag, .. }
            | Msg::Rflush { tag }
            | Msg::Twalk { tag, .. }
            | Msg::Rwalk { tag, .. }
            | Msg::Topen { tag, .. }
            | Msg::Ropen { tag, .. }
            | Msg::Tcreate { tag, .. }
            | Msg::Rcreate { tag, .. }
            | Msg::Tread { tag, .. }
            | Msg::Rread { tag, .. }
            | Msg::Twrite { tag, .. }
            | Msg::Rwrite { tag, .. }
            | Msg::Tclunk { tag, .. }
            | Msg::Rclunk { tag }
            | Msg::Tremove { tag, .. }
            | Msg::Rremove { tag }
            | Msg::Tstat { tag, .. }
            | Msg::Rstat { tag, .. }
            | Msg::Twstat { tag, .. }
            | Msg::Rwstat { tag }
            | Msg::Tcompound { tag, .. }
            | Msg::Rcompound { tag, .. }
            | Msg::Tstream { tag, .. }
            | Msg::Rstream { tag, .. }
            | Msg::TleaseRevoke { tag, .. }
            | Msg::RleaseAck { tag, .. }
            | Msg::TfaultEvent { tag, .. }
            | Msg::RfaultAck { tag, .. }
            | Msg::Tack { tag }
            | Msg::Rack { tag }
            | Msg::Tsync { tag, .. }
            | Msg::Rsync { tag } => *tag,
        }
    }

    /// Sets the message's tag.
    pub fn set_tag(&mut self, tag: u16) {
        *match self {
            Msg::Tversion { tag, .. }
            | Msg::TversionFeature { tag, .. }
            | Msg::Rversion { tag, .. }
            | Msg::RversionEpoch { tag, .. }
            | Msg::RversionFeature { tag, .. }
            | Msg::Tauth { tag, .. }
            | Msg::Rauth { tag, .. }
            | Msg::Tattach { tag, .. }
            | Msg::Rattach { tag, .. }
            | Msg::Rerror { tag, .. }
            | Msg::Tflush { tag, .. }
            | Msg::Rflush { tag }
            | Msg::Twalk { tag, .. }
            | Msg::Rwalk { tag, .. }
            | Msg::Topen { tag, .. }
            | Msg::Ropen { tag, .. }
            | Msg::Tcreate { tag, .. }
            | Msg::Rcreate { tag, .. }
            | Msg::Tread { tag, .. }
            | Msg::Rread { tag, .. }
            | Msg::Twrite { tag, .. }
            | Msg::Rwrite { tag, .. }
            | Msg::Tclunk { tag, .. }
            | Msg::Rclunk { tag }
            | Msg::Tremove { tag, .. }
            | Msg::Rremove { tag }
            | Msg::Tstat { tag, .. }
            | Msg::Rstat { tag, .. }
            | Msg::Twstat { tag, .. }
            | Msg::Rwstat { tag }
            | Msg::Tcompound { tag, .. }
            | Msg::Rcompound { tag, .. }
            | Msg::Tstream { tag, .. }
            | Msg::Rstream { tag, .. }
            | Msg::TleaseRevoke { tag, .. }
            | Msg::RleaseAck { tag, .. }
            | Msg::TfaultEvent { tag, .. }
            | Msg::RfaultAck { tag, .. }
            | Msg::Tack { tag }
            | Msg::Rack { tag }
            | Msg::Tsync { tag, .. }
            | Msg::Rsync { tag } => tag,
        } = tag;
    }

    /// `convM2S`: the message at the buffer's start and the bytes it took
    /// — its own size field — or `None` when it is not one.
    ///
    /// The bounds are the buffer's, as the donor's are `nap`'s: a message
    /// whose size field counts fewer bytes than its fields take is none,
    /// and one whose fields fit with bytes to spare is itself, taking its
    /// size field's bytes and no more.
    pub fn decode(buf: &[u8]) -> Option<(Msg, usize)> {
        let mut c = Cursor { buf, p: 0 };
        let size = c.u32()? as usize;
        if size < HEADER_LEN || size > buf.len() {
            return None;
        }
        let number = c.u8()?;
        let tag = c.u16()?;
        let body = buf.get(HEADER_LEN..size)?;
        let msg = Msg::decode_body(number, tag, body)?;
        Some((msg, size))
    }

    /// Decode a message body (no `size/type/tag` head) with its tag.
    pub fn decode_body(typ: u8, tag: u16, body: &[u8]) -> Option<Msg> {
        let mut c = Cursor { buf: body, p: 0 };
        let kind = Type::from_u8(typ)?;
        let msg = match kind {
            Type::Tversion => {
                let msize = c.u32()?;
                let version = c.string()?;
                match c.buf.len().checked_sub(c.p)? {
                    0 => Msg::Tversion { tag, msize, version },
                    4 => {
                        let feature_mask = c.u32()?;
                        Msg::TversionFeature { tag, msize, version, feature_mask }
                    }
                    _ => return None,
                }
            }
            Type::Rversion => {
                let msize = c.u32()?;
                let version = c.string()?;
                match c.buf.len().checked_sub(c.p)? {
                    0 => Msg::Rversion { tag, msize, version },
                    2 => {
                        let epoch = c.u16()?;
                        Msg::RversionEpoch { tag, msize, version, epoch }
                    }
                    6 => {
                        let epoch = c.u16()?;
                        let feature_mask = c.u32()?;
                        Msg::RversionFeature { tag, msize, version, epoch, feature_mask }
                    }
                    _ => return None,
                }
            }
            Type::Tauth => {
                let afid = c.u32()?;
                let uname = c.string()?;
                let aname = c.string()?;
                Msg::Tauth { tag, afid, uname, aname }
            }
            Type::Rauth => {
                let aqid = c.qid()?;
                Msg::Rauth { tag, aqid }
            }
            Type::Tattach => {
                let fid = c.u32()?;
                let afid = c.u32()?;
                let uname = c.string()?;
                let aname = c.string()?;
                Msg::Tattach { tag, fid, afid, uname, aname }
            }
            Type::Rattach => {
                let qid = c.qid()?;
                Msg::Rattach { tag, qid }
            }
            Type::Rerror => {
                let ename = c.string()?;
                Msg::Rerror { tag, ename }
            }
            Type::Tflush => {
                let oldtag = c.u16()?;
                Msg::Tflush { tag, oldtag }
            }
            Type::Rflush => Msg::Rflush { tag },
            Type::Twalk => {
                let fid = c.u32()?;
                let newfid = c.u32()?;
                let nwname = c.u16()? as usize;
                if nwname > MAX_WELEM {
                    return None;
                }
                let mut wname = Vec::with_capacity(nwname);
                for _ in 0..nwname {
                    wname.push(c.string()?);
                }
                Msg::Twalk { tag, fid, newfid, wname }
            }
            Type::Rwalk => {
                let nwqid = c.u16()? as usize;
                if nwqid > MAX_WELEM {
                    return None;
                }
                let mut wqid = Vec::with_capacity(nwqid);
                for _ in 0..nwqid {
                    wqid.push(c.qid()?);
                }
                Msg::Rwalk { tag, wqid }
            }
            Type::Topen => {
                let fid = c.u32()?;
                let mode = c.u8()?;
                Msg::Topen { tag, fid, mode }
            }
            Type::Ropen | Type::Rcreate => {
                let qid = c.qid()?;
                let iounit = c.u32()?;
                if kind == Type::Ropen {
                    Msg::Ropen { tag, qid, iounit }
                } else {
                    Msg::Rcreate { tag, qid, iounit }
                }
            }
            Type::Tcreate => {
                let fid = c.u32()?;
                let name = c.string()?;
                let perm = c.u32()?;
                let mode = c.u8()?;
                Msg::Tcreate { tag, fid, name, perm, mode }
            }
            Type::Tread => {
                let fid = c.u32()?;
                let offset = c.i64()?;
                let count = c.u32()?;
                Msg::Tread { tag, fid, offset, count }
            }
            Type::Rread => {
                let count = c.u32()? as usize;
                let data = c.take(count)?.to_vec();
                Msg::Rread { tag, data }
            }
            Type::Twrite => {
                let fid = c.u32()?;
                let offset = c.i64()?;
                let count = c.u32()? as usize;
                let data = c.take(count)?.to_vec();
                Msg::Twrite { tag, fid, offset, data }
            }
            Type::Rwrite => {
                let count = c.u32()?;
                Msg::Rwrite { tag, count }
            }
            Type::Tclunk => {
                let fid = c.u32()?;
                Msg::Tclunk { tag, fid }
            }
            Type::Rclunk => Msg::Rclunk { tag },
            Type::Tremove => {
                let fid = c.u32()?;
                Msg::Tremove { tag, fid }
            }
            Type::Rremove => Msg::Rremove { tag },
            Type::Tstat => {
                let fid = c.u32()?;
                Msg::Tstat { tag, fid }
            }
            Type::Rstat => {
                let nstat = c.u16()? as usize;
                let stat = c.take(nstat)?.to_vec();
                Msg::Rstat { tag, stat }
            }
            Type::Twstat => {
                let fid = c.u32()?;
                let nstat = c.u16()? as usize;
                let stat = c.take(nstat)?.to_vec();
                Msg::Twstat { tag, fid, stat }
            }
            Type::Rwstat => Msg::Rwstat { tag },
            Type::Tcompound => {
                let num_ops = c.u16()?;
                let op_stream = c.take(c.buf.len() - c.p)?.to_vec();
                Msg::Tcompound { tag, num_ops, op_stream }
            }
            Type::Rcompound => {
                let num_completed = c.u16()?;
                let status = c.u16()?;
                let result_stream = c.take(c.buf.len() - c.p)?.to_vec();
                Msg::Rcompound { tag, num_completed, status, result_stream }
            }
            Type::Tstream => {
                let handle = c.take(8)?;
                let mut fid_handle = [0u8; 8];
                fid_handle.copy_from_slice(handle);
                let stream_id = c.u32()?;
                let offset = c.u64()?;
                let count = c.u32()?;
                let flags = c.u16()?;
                let reserved = c.u16()?;
                if reserved != 0 {
                    return None;
                }
                let data = if c.p == c.buf.len() {
                    Vec::new()
                } else {
                    c.take(count as usize)?.to_vec()
                };
                Msg::Tstream { tag, fid_handle, stream_id, offset, count, flags, data }
            }
            Type::Rstream => {
                let stream_id = c.u32()?;
                let chunk_seq = c.u64()?;
                let count = c.u32()? as usize;
                let data = c.take(count)?.to_vec();
                Msg::Rstream { tag, stream_id, chunk_seq, data }
            }
            Type::TleaseRevoke => {
                let qid_path = c.u64()?;
                let lease_gen = c.u64()?;
                let target_mode = c.u8()?;
                let num_blocks = c.u32()?;
                let expected = usize::try_from(num_blocks).ok()?.checked_mul(8)?;
                if c.buf.len().checked_sub(c.p)? != expected {
                    return None;
                }
                let block_ranges = c.take(expected)?.to_vec();
                Msg::TleaseRevoke {
                    tag,
                    qid_path,
                    lease_gen,
                    target_mode,
                    num_blocks,
                    block_ranges,
                }
            }
            Type::RleaseAck => {
                let qid_path = c.u64()?;
                let lease_gen = c.u64()?;
                let client_status = c.u8()?;
                Msg::RleaseAck { tag, qid_path, lease_gen, client_status }
            }
            Type::TfaultEvent => {
                if !is_server_callback_tag(tag) || body.len() != RAS_EVENT_BODY_LEN {
                    return None;
                }
                let event = RasEvent::decode(c.take(RAS_EVENT_BODY_LEN)?).ok()?;
                Msg::TfaultEvent { tag, event }
            }
            Type::RfaultAck => {
                if !is_server_callback_tag(tag) || body.len() != RFAULT_ACK_BODY_LEN {
                    return None;
                }
                let ack = RasAck::decode(c.take(RFAULT_ACK_BODY_LEN)?).ok()?;
                Msg::RfaultAck { tag, ack }
            }
            Type::Tack => Msg::Tack { tag },
            Type::Rack => Msg::Rack { tag },
            Type::Tsync => {
                if body.len() != 8 {
                    return None;
                }
                let lease_generation = c.u64()?;
                Msg::Tsync { tag, lease_generation }
            }
            Type::Rsync => {
                if !body.is_empty() {
                    return None;
                }
                Msg::Rsync { tag }
            }
        };
        (c.p == body.len()).then_some(msg)
    }

    /// The body fields without the `size/type/tag` head.
    fn write_body(&self, t: &mut Target<'_>) -> Option<()> {
        match self {
            Msg::Tversion { msize, version, .. } | Msg::Rversion { msize, version, .. } => {
                put_u32(t, *msize)?;
                put_string(t, version)?;
            }
            Msg::RversionEpoch { msize, version, epoch, .. } => {
                put_u32(t, *msize)?;
                put_string(t, version)?;
                put_u16(t, *epoch)?;
            }
            Msg::TversionFeature { msize, version, feature_mask, .. } => {
                put_u32(t, *msize)?;
                put_string(t, version)?;
                put_u32(t, *feature_mask)?;
            }
            Msg::RversionFeature { msize, version, epoch, feature_mask, .. } => {
                put_u32(t, *msize)?;
                put_string(t, version)?;
                put_u16(t, *epoch)?;
                put_u32(t, *feature_mask)?;
            }
            Msg::Tauth { afid, uname, aname, .. } => {
                put_u32(t, *afid)?;
                put_string(t, uname)?;
                put_string(t, aname)?;
            }
            Msg::Rauth { aqid, .. } => put_qid(t, aqid)?,
            Msg::Tattach { fid, afid, uname, aname, .. } => {
                put_u32(t, *fid)?;
                put_u32(t, *afid)?;
                put_string(t, uname)?;
                put_string(t, aname)?;
            }
            Msg::Rattach { qid, .. } => put_qid(t, qid)?,
            Msg::Rerror { ename, .. } => put_string(t, ename)?,
            Msg::Tflush { oldtag, .. } => put_u16(t, *oldtag)?,
            Msg::Rflush { .. }
            | Msg::Rclunk { .. }
            | Msg::Rremove { .. }
            | Msg::Rwstat { .. }
            | Msg::Tack { .. }
            | Msg::Rack { .. }
            | Msg::Rsync { .. } => {}
            Msg::Twalk { fid, newfid, wname, .. } => {
                put_u32(t, *fid)?;
                put_u32(t, *newfid)?;
                put_u16(t, u16::try_from(wname.len()).ok()?)?;
                if wname.len() > MAX_WELEM {
                    return None;
                }
                for name in wname {
                    put_string(t, name)?;
                }
            }
            Msg::Rwalk { wqid, .. } => {
                put_u16(t, u16::try_from(wqid.len()).ok()?)?;
                if wqid.len() > MAX_WELEM {
                    return None;
                }
                for qid in wqid {
                    put_qid(t, qid)?;
                }
            }
            Msg::Topen { fid, mode, .. } => {
                put_u32(t, *fid)?;
                put_u8(t, *mode)?;
            }
            Msg::Ropen { qid, iounit, .. } | Msg::Rcreate { qid, iounit, .. } => {
                put_qid(t, qid)?;
                put_u32(t, *iounit)?;
            }
            Msg::Tcreate { fid, name, perm, mode, .. } => {
                put_u32(t, *fid)?;
                put_string(t, name)?;
                put_u32(t, *perm)?;
                put_u8(t, *mode)?;
            }
            Msg::Tread { fid, offset, count, .. } => {
                put_u32(t, *fid)?;
                put_i64(t, *offset)?;
                put_u32(t, *count)?;
            }
            Msg::Rread { data, .. } => {
                put_u32(t, u32::try_from(data.len()).ok()?)?;
                t.room(data.len()).then(|| t.put(data))?;
            }
            Msg::Twrite { fid, offset, data, .. } => {
                put_u32(t, *fid)?;
                put_i64(t, *offset)?;
                put_u32(t, u32::try_from(data.len()).ok()?)?;
                t.room(data.len()).then(|| t.put(data))?;
            }
            Msg::Rwrite { count, .. } => put_u32(t, *count)?,
            Msg::Tclunk { fid, .. } | Msg::Tremove { fid, .. } | Msg::Tstat { fid, .. } => {
                put_u32(t, *fid)?;
            }
            Msg::Rstat { stat, .. } => {
                put_u16(t, u16::try_from(stat.len()).ok()?)?;
                t.room(stat.len()).then(|| t.put(stat))?;
            }
            Msg::Twstat { fid, stat, .. } => {
                put_u32(t, *fid)?;
                put_u16(t, u16::try_from(stat.len()).ok()?)?;
                t.room(stat.len()).then(|| t.put(stat))?;
            }
            Msg::Tcompound { num_ops, op_stream, .. } => {
                put_u16(t, *num_ops)?;
                t.room(op_stream.len()).then(|| t.put(op_stream))?;
            }
            Msg::Rcompound { num_completed, status, result_stream, .. } => {
                put_u16(t, *num_completed)?;
                put_u16(t, *status)?;
                t.room(result_stream.len()).then(|| t.put(result_stream))?;
            }
            Msg::Tstream { fid_handle, stream_id, offset, count, flags, data, .. } => {
                if !data.is_empty() && data.len() as u32 != *count {
                    return None;
                }
                t.room(8).then(|| t.put(fid_handle))?;
                put_u32(t, *stream_id)?;
                put_u64(t, *offset)?;
                put_u32(t, *count)?;
                put_u16(t, *flags)?;
                put_u16(t, 0)?;
                t.room(data.len()).then(|| t.put(data))?;
            }
            Msg::Rstream { stream_id, chunk_seq, data, .. } => {
                put_u32(t, *stream_id)?;
                put_u64(t, *chunk_seq)?;
                put_u32(t, u32::try_from(data.len()).ok()?)?;
                t.room(data.len()).then(|| t.put(data))?;
            }
            Msg::TleaseRevoke {
                qid_path,
                lease_gen,
                target_mode,
                num_blocks,
                block_ranges,
                ..
            } => {
                let expected = usize::try_from(*num_blocks).ok()?.checked_mul(8)?;
                if block_ranges.len() != expected {
                    return None;
                }
                put_u64(t, *qid_path)?;
                put_u64(t, *lease_gen)?;
                put_u8(t, *target_mode)?;
                put_u32(t, *num_blocks)?;
                t.room(block_ranges.len()).then(|| t.put(block_ranges))?;
            }
            Msg::RleaseAck { qid_path, lease_gen, client_status, .. } => {
                put_u64(t, *qid_path)?;
                put_u64(t, *lease_gen)?;
                let status = LeaseAckStatus::from_u8(*client_status)
                    .map_or(*client_status, |status| status.as_u8());
                put_u8(t, status)?;
            }
            Msg::TfaultEvent { tag, event } => {
                if !is_server_callback_tag(*tag) {
                    return None;
                }
                event.validate().ok()?;
                t.room(RAS_EVENT_BODY_LEN).then(|| t.put(&event.encode()))?;
            }
            Msg::RfaultAck { tag, ack } => {
                if !is_server_callback_tag(*tag) {
                    return None;
                }
                t.room(RFAULT_ACK_BODY_LEN).then(|| t.put(&ack.encode()))?;
            }
            Msg::Tsync { lease_generation, .. } => put_u64(t, *lease_generation)?,
        }
        Some(())
    }

    /// The message's body bytes without the classic head.
    pub fn encode_body_vec(&self) -> Option<Vec<u8>> {
        let mut t = Target::Count(0);
        self.write_body(&mut t)?;
        let mut bytes = vec![0u8; t.len()];
        let mut w = Target::Write { out: &mut bytes, p: 0 };
        self.write_body(&mut w)?;
        Some(bytes)
    }

    /// The head and the fields, in the wire's order, to wherever the
    /// target keeps them: how many bytes the message is, or `None` for
    /// what the wire cannot say — a string over [`MAX_STRING`] bytes, more
    /// than [`MAX_WELEM`] names or qids, a count over thirty-two bits.
    fn write(&self, t: &mut Target<'_>) -> Option<usize> {
        put_u32(t, 0)?; // the size, put back by the caller once it is known
        put_u8(t, self.kind().number())?;
        put_u16(t, self.tag())?;
        self.write_body(t)?;
        Some(t.len())
    }

    /// `sizeS2M`: how many bytes the message is on the wire.
    pub fn encoded_size(&self) -> Option<usize> {
        let mut t = Target::Count(0);
        let size = self.write(&mut t)?;
        usize::try_from(u32::try_from(size).ok()?).ok()
    }

    /// `convS2M`: the message into `out`'s start.
    pub fn encode_into(&self, out: &mut [u8]) -> Option<usize> {
        let size = self.encoded_size()?;
        if size > out.len() {
            return None;
        }
        let mut t = Target::Write { out, p: 0 };
        let written = self.write(&mut t)?;
        out[..4].copy_from_slice(&(written as u32).to_le_bytes());
        Some(written)
    }

    /// The message's bytes.
    pub fn to_vec(&self) -> Option<Vec<u8>> {
        let mut bytes = vec![0u8; self.encoded_size()?];
        self.encode_into(&mut bytes)?;
        Some(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        assert!(s.len() % 2 == 0, "{s}");
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// One of every type, as the donor's `convS2M` wrote it: a hand of
    /// fields over small tags, to be encoded to the same bytes.
    fn samples() -> Vec<Msg> {
        let q = Qid::new(Qid::QTDIR, 7, 0x0102_0304_0506_0708);
        vec![
            Msg::Tversion { tag: 0xffff, msize: 8216, version: VERSION.to_vec() },
            Msg::TversionFeature {
                tag: 0xffff,
                msize: 8216,
                version: VERSION.to_vec(),
                feature_mask: FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK,
            },
            Msg::Rversion { tag: 0xffff, msize: 8216, version: VERSION.to_vec() },
            Msg::RversionEpoch { tag: 0xffff, msize: 8216, version: VERSION.to_vec(), epoch: 7 },
            Msg::RversionFeature {
                tag: 0xffff,
                msize: 8216,
                version: VERSION.to_vec(),
                epoch: 7,
                feature_mask: FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK,
            },
            Msg::Tauth { tag: 1, afid: 999, uname: b"glenda".to_vec(), aname: b"".to_vec() },
            Msg::Rauth { tag: 1, aqid: q },
            Msg::Tattach {
                tag: 2,
                fid: 0,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            Msg::Rattach { tag: 2, qid: q },
            Msg::Rerror { tag: 3, ename: b"file not found".to_vec() },
            Msg::Tflush { tag: 4, oldtag: 3 },
            Msg::Rflush { tag: 4 },
            Msg::Twalk { tag: 5, fid: 0, newfid: 1, wname: vec![b"a".to_vec(), b"bc".to_vec()] },
            Msg::Rwalk { tag: 5, wqid: vec![q, Qid::new(0, 0, 0)] },
            Msg::Topen { tag: 6, fid: 1, mode: 0 },
            Msg::Ropen { tag: 6, qid: q, iounit: 0 },
            Msg::Tcreate { tag: 7, fid: 1, name: b"x".to_vec(), perm: 0o644, mode: 1 },
            Msg::Rcreate { tag: 7, qid: q, iounit: 8216 },
            Msg::Tread { tag: 8, fid: 1, offset: -1, count: 8192 },
            Msg::Rread { tag: 8, data: b"hello".to_vec() },
            Msg::Twrite { tag: 9, fid: 1, offset: 1 << 40, data: b"hello".to_vec() },
            Msg::Rwrite { tag: 9, count: 5 },
            Msg::Tclunk { tag: 10, fid: 1 },
            Msg::Rclunk { tag: 10 },
            Msg::Tremove { tag: 11, fid: 1 },
            Msg::Rremove { tag: 11 },
            Msg::Tstat { tag: 12, fid: 1 },
            Msg::Rstat { tag: 12, stat: vec![1, 2, 3] },
            Msg::Twstat { tag: 13, fid: 1, stat: vec![9] },
            Msg::Rwstat { tag: 13 },
            Msg::Tcompound {
                tag: 14,
                num_ops: 2,
                op_stream: vec![7, 0, 0, 0, 110, 14, 0],
            },
            Msg::Rcompound {
                tag: 14,
                num_completed: 2,
                status: 0,
                result_stream: vec![7, 0, 0, 0, 111, 14, 0],
            },
            Msg::Tstream {
                tag: 15,
                fid_handle: [1, 2, 3, 4, 5, 6, 7, 8],
                stream_id: 9,
                offset: 10,
                count: 4,
                flags: STREAM_DATA,
                data: b"abcd".to_vec(),
            },
            Msg::Rstream {
                tag: 15,
                stream_id: 9,
                chunk_seq: 14,
                data: b"wxyz".to_vec(),
            },
            Msg::TleaseRevoke {
                tag: 0x8000,
                qid_path: 0x1122_3344_5566_7788,
                lease_gen: 2,
                target_mode: 2,
                num_blocks: 1,
                block_ranges: vec![0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff],
            },
            Msg::RleaseAck {
                tag: 0x8000,
                qid_path: 0x1122_3344_5566_7788,
                lease_gen: 2,
                client_status: 0,
            },
            Msg::TfaultEvent {
                tag: 0x8001,
                event: RasEvent {
                    event_kind: RasEventKind::ThermalPower,
                    severity: RasSeverity::Critical,
                    affected_id: 0x1122_3344,
                    source_node_id: [0x5a; 16],
                    event_seq: 0x0102_0304_0506_0708,
                    timestamp_ns: 0x1112_1314_1516_1718,
                    eta_ns: RAS_ETA_ABSENT,
                    pid: RAS_NO_PID,
                    proc_gen: 0,
                },
            },
            Msg::RfaultAck {
                tag: 0x8001,
                ack: RasAck {
                    event_seq: 0x0102_0304_0506_0708,
                    status: RasAckStatus::Accepted,
                },
            },
            Msg::Tack { tag: NOTAG },
            Msg::Rack { tag: NOTAG },
            Msg::Tsync { tag: 16, lease_generation: 0x0102_0304_0506_0708 },
            Msg::Rsync { tag: 16 },
        ]
    }

    #[test]
    fn type_numbers_names_and_the_illegal_one() {
        let names = [
            "Tversion", "Rversion", "Tauth", "Rauth", "Tattach", "Rattach", "Rerror", "Tflush",
            "Rflush", "Twalk", "Rwalk", "Topen", "Ropen", "Tcreate", "Rcreate", "Tread", "Rread",
            "Twrite", "Rwrite", "Tclunk", "Rclunk", "Tremove", "Rremove", "Tstat", "Rstat",
            "Twstat", "Rwstat", "Tcompound", "Rcompound", "Tstream", "Rstream", "Tlease_revoke",
            "Rlease_ack", "Tfault_event", "Rfault_ack", "Tack", "Rack", "Tsync", "Rsync",
        ];
        let mut seen = Vec::new();
        for n in 0..=255u8 {
            match Type::from_u8(n) {
                Some(t) => seen.push((n, t.name())),
                None => assert!(
                    !(100..=127).contains(&n) || n == 106,
                    "unexpected base type {n}"
                ),
            }
        }
        let mut expected: Vec<u8> = (100..=127).filter(|&n| n != 106).collect();
        expected.extend(130..=135);
        expected.extend(140..=141);
        expected.extend(142..=145);
        assert_eq!(seen.iter().map(|&(n, _)| n).collect::<Vec<_>>(), expected);
        assert_eq!(seen.iter().map(|&(_, name)| name).collect::<Vec<_>>(), names.to_vec());
        for t in [
            Type::Tversion,
            Type::Tattach,
            Type::Twstat,
            Type::Tcompound,
            Type::Tstream,
            Type::TfaultEvent,
            Type::Tack,
            Type::Tsync,
        ] {
            assert!(t.is_request());
            assert_eq!(t.reply().map(|r| r.number()), Some(t.number() + 1));
        }
        for t in [
            Type::Rerror,
            Type::Rwstat,
            Type::Rcompound,
            Type::Rstream,
            Type::RleaseAck,
            Type::RfaultAck,
            Type::Rack,
            Type::Rsync,
        ] {
            assert!(!t.is_request());
            assert_eq!(t.reply(), None);
        }
        assert_eq!(Type::Tversion.to_string(), "Tversion");
    }

    #[test]
    fn every_type_round_trips_through_its_own_bytes() {
        for msg in samples() {
            let bytes = msg.to_vec().unwrap();
            assert_eq!(bytes.len(), msg.encoded_size().unwrap(), "{msg:?}");
            assert_eq!(u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize, bytes.len());
            let (back, took) = Msg::decode(&bytes).unwrap_or_else(|| panic!("decodes {msg:?}"));
            assert_eq!(took, bytes.len(), "{msg:?}");
            assert_eq!(back, msg);
        }
    }

    #[test]
    fn the_wire_bytes_of_a_few_are_the_protocols() {
        // Written out by hand from stat(5), each one a whole message.
        let msg = Msg::Tversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() };
        assert_eq!(hex(&msg.to_vec().unwrap()), "1300000064ffff182000000600395032303030");
        let msg = Msg::Tflush { tag: 4, oldtag: 3 };
        assert_eq!(hex(&msg.to_vec().unwrap()), "090000006c04000300");
        let msg = Msg::Rwstat { tag: 13 };
        assert_eq!(hex(&msg.to_vec().unwrap()), "070000007f0d00");
    }

    fn version_frame(typ: u8, msize: u32, version: &[u8], tail: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&msize.to_le_bytes());
        body.extend_from_slice(&(version.len() as u16).to_le_bytes());
        body.extend_from_slice(version);
        body.extend_from_slice(tail);
        let mut bytes = Vec::with_capacity(HEADER_LEN + body.len());
        bytes.extend_from_slice(&((HEADER_LEN + body.len()) as u32).to_le_bytes());
        bytes.push(typ);
        bytes.extend_from_slice(&0x1234u16.to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    #[test]
    fn version_optional_tails_encode_and_decode_exactly() {
        let legacy_t = Msg::Tversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() };
        assert_eq!(legacy_t.to_vec().unwrap().len(), 19);
        assert_eq!(Msg::decode(&legacy_t.to_vec().unwrap()), Some((legacy_t, 19)));
        let legacy_r = Msg::Rversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() };
        assert_eq!(legacy_r.to_vec().unwrap().len(), 19);
        assert_eq!(Msg::decode(&legacy_r.to_vec().unwrap()), Some((legacy_r, 19)));

        let feature = Msg::TversionFeature {
            tag: NOTAG,
            msize: 8216,
            version: VERSION.to_vec(),
            feature_mask: 0x1122_3344,
        };
        let bytes = feature.to_vec().unwrap();
        assert_eq!(bytes.len(), 23);
        assert_eq!(&bytes[19..23], &0x1122_3344u32.to_le_bytes());
        assert_eq!(Msg::decode(&bytes), Some((feature, 23)));
        assert_eq!(
            Msg::decode(&version_frame(
                Type::Tversion.number(),
                8216,
                VERSION,
                &0x1122_3344u32.to_le_bytes(),
            )),
            Some((
                Msg::TversionFeature {
                    tag: 0x1234,
                    msize: 8216,
                    version: VERSION.to_vec(),
                    feature_mask: 0x1122_3344,
                },
                23,
            ))
        );

        let epoch = Msg::RversionEpoch {
            tag: NOTAG,
            msize: 8216,
            version: VERSION.to_vec(),
            epoch: 0x5566,
        };
        let bytes = epoch.to_vec().unwrap();
        assert_eq!(bytes.len(), 21);
        assert_eq!(&bytes[19..21], &0x5566u16.to_le_bytes());
        assert_eq!(Msg::decode(&bytes), Some((epoch, 21)));

        let both = Msg::RversionFeature {
            tag: NOTAG,
            msize: 8216,
            version: VERSION.to_vec(),
            epoch: 0x5566,
            feature_mask: 0x1122_3344,
        };
        let bytes = both.to_vec().unwrap();
        assert_eq!(bytes.len(), 25);
        assert_eq!(&bytes[19..21], &0x5566u16.to_le_bytes());
        assert_eq!(&bytes[21..25], &0x1122_3344u32.to_le_bytes());
        assert_eq!(Msg::decode(&bytes), Some((both, 25)));
        let mut tail = Vec::new();
        tail.extend_from_slice(&0x5566u16.to_le_bytes());
        tail.extend_from_slice(&0x1122_3344u32.to_le_bytes());
        assert_eq!(
            Msg::decode(&version_frame(Type::Rversion.number(), 8216, VERSION, &tail)),
            Some((
                Msg::RversionFeature {
                    tag: 0x1234,
                    msize: 8216,
                    version: VERSION.to_vec(),
                    epoch: 0x5566,
                    feature_mask: 0x1122_3344,
                },
                25,
            ))
        );

        let zero = Msg::RversionFeature {
            tag: NOTAG,
            msize: 8216,
            version: VERSION.to_vec(),
            epoch: 0,
            feature_mask: 0,
        };
        let bytes = zero.to_vec().unwrap();
        assert_eq!(bytes.len(), 25);
        assert_eq!(Msg::decode(&bytes), Some((zero, 25)));
    }

    #[test]
    fn version_tails_with_bad_or_truncated_lengths_are_rejected() {
        for tail_len in [1usize, 2, 3, 5, 6, 7, 8] {
            let bytes = version_frame(Type::Tversion.number(), 8216, VERSION, &vec![0u8; tail_len]);
            assert!(Msg::decode(&bytes).is_none(), "Tversion tail {tail_len}");
        }
        for tail_len in [1usize, 3, 4, 5, 7, 8, 10] {
            let bytes = version_frame(Type::Rversion.number(), 8216, VERSION, &vec![0u8; tail_len]);
            assert!(Msg::decode(&bytes).is_none(), "Rversion tail {tail_len}");
        }
        let full = version_frame(Type::Tversion.number(), 8216, VERSION, &[1, 2, 3, 4]);
        assert_eq!(Msg::decode(&full).unwrap().1, full.len());
        assert!(Msg::decode(&full[..full.len() - 1]).is_none());
        let epoch = version_frame(Type::Rversion.number(), 8216, VERSION, &[1, 2]);
        assert_eq!(Msg::decode(&epoch).unwrap().1, epoch.len());
        assert!(Msg::decode(&epoch[..epoch.len() - 1]).is_none());
    }

    #[test]
    fn a_truncated_message_is_none_at_every_length() {
        for msg in samples() {
            let bytes = msg.to_vec().unwrap();
            for cut in 0..bytes.len() {
                assert!(Msg::decode(&bytes[..cut]).is_none(), "{msg:?} cut to {cut}");
            }
        }
    }

    #[test]
    fn the_size_field_must_count_the_message_exactly() {
        let bytes = samples()[0].to_vec().unwrap();
        for delta in [1u32, 2, 0xffff_ffffu32.wrapping_mul(2), 0xffff_ffff] {
            let mut wrong = bytes.clone();
            let size = (bytes.len() as u32).wrapping_add(delta);
            wrong[..4].copy_from_slice(&size.to_le_bytes());
            assert!(Msg::decode(&wrong).is_none(), "size off by {delta}");
        }
        // A size under seven is none before the type is read.
        for size in 0u32..7 {
            let mut wrong = bytes.clone();
            wrong[..4].copy_from_slice(&size.to_le_bytes());
            assert!(Msg::decode(&wrong).is_none(), "size {size}");
        }
        // Bytes after the message are not the message's: it still decodes,
        // taking its own size.
        let mut padded = bytes.clone();
        padded.extend_from_slice(b"junk");
        let (back, took) = Msg::decode(&padded).unwrap();
        assert_eq!((back, took), (samples()[0].clone(), bytes.len()));
    }

    #[test]
    fn an_unknown_type_is_none() {
        let mut bytes = samples()[0].to_vec().unwrap();
        for number in [99u8, 106, 128, 255] {
            bytes[4] = number;
            assert!(Msg::decode(&bytes).is_none(), "type {number}");
        }
    }

    #[test]
    fn a_count_the_buffer_does_not_hold_is_none() {
        // Twrite, count 5, three bytes of data.
        let bytes = unhex("1a00000076010000000000000000000000000005000000616263");
        assert!(Msg::decode(&bytes).is_none());
        let bytes = unhex("1c000000760100000000000500000000000000050000006162636465");
        let (msg, took) = Msg::decode(&bytes).unwrap();
        assert_eq!(took, 28);
        assert_eq!(msg, Msg::Twrite { tag: 1, fid: 0, offset: 5, data: b"abcde".to_vec() });
    }

    #[test]
    fn sixteen_names_are_a_walk_and_seventeen_are_none() {
        let q = Qid::new(Qid::QTFILE, 0, 1);
        let sixteen = Msg::Rwalk { tag: 0, wqid: vec![q; 16] };
        assert!(Msg::decode(&sixteen.to_vec().unwrap()).is_some());
        let seventeen = Msg::Rwalk { tag: 0, wqid: vec![q; 17] };
        assert!(seventeen.encoded_size().is_none());
        assert!(seventeen.to_vec().is_none());
        // And the donor's bytes for seventeen — nwqid 17, then the qids —
        // are not a message either way.
        let mut bytes = vec![0, 0, 0, 0, 111, 0, 0, 17, 0];
        for _ in 0..17 {
            bytes.extend_from_slice(&[0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        }
        let size = bytes.len() as u32;
        bytes[..4].copy_from_slice(&size.to_le_bytes());
        assert!(Msg::decode(&bytes).is_none());
    }

    #[test]
    fn a_string_keeps_every_byte_including_a_zero() {
        let msg = Msg::Rerror { tag: 1, ename: b"ab\0cd".to_vec() };
        let bytes = msg.to_vec().unwrap();
        let (back, _) = Msg::decode(&bytes).unwrap();
        assert_eq!(back, msg);
        // An empty string is two zero bytes.
        let msg = Msg::Rerror { tag: 1, ename: Vec::new() };
        assert_eq!(hex(&msg.to_vec().unwrap()), "090000006b01000000");
    }

    #[test]
    fn a_string_the_wire_cannot_count_is_refused() {
        let longest = vec![b'x'; MAX_STRING];
        let msg = Msg::Rerror { tag: 0, ename: longest };
        let bytes = msg.to_vec().unwrap();
        assert_eq!(bytes.len(), 7 + 2 + MAX_STRING);
        assert_eq!(bytes[7..9], [0xff, 0xff]);
        assert!(Msg::decode(&bytes).is_some());

        let msg = Msg::Rerror { tag: 0, ename: vec![b'x'; MAX_STRING + 1] };
        assert!(msg.encoded_size().is_none());
        assert!(msg.to_vec().is_none());
    }

    #[test]
    fn encoding_into_a_short_buffer_writes_nothing() {
        for msg in samples() {
            let bytes = msg.to_vec().unwrap();
            for room in 0..bytes.len() {
                let mut out = vec![0xaa; room];
                assert!(msg.encode_into(&mut out).is_none(), "{msg:?} in {room}");
                assert!(out.iter().all(|&b| b == 0xaa), "{msg:?} in {room} wrote");
            }
            let mut out = vec![0xaa; bytes.len() + 3];
            assert_eq!(msg.encode_into(&mut out), Some(bytes.len()));
            assert_eq!(out[..bytes.len()], bytes[..]);
            assert_eq!(&out[bytes.len()..], &[0xaa; 3]);
        }
    }

    #[test]
    fn tags_are_read_and_set_on_every_type() {
        for mut msg in samples() {
            assert_eq!(msg.kind().number(), msg.to_vec().unwrap()[4]);
            msg.set_tag(0xbeef);
            assert_eq!(msg.tag(), 0xbeef);
            let (back, _) = Msg::decode(&msg.to_vec().unwrap()).unwrap();
            assert_eq!(back.tag(), 0xbeef);
        }
    }

    #[test]
    fn fields_take_the_donor_widths() {
        // The negative offset and the big one come back bit for bit.
        let read = Msg::Tread { tag: 0, fid: u32::MAX, offset: -2, count: u32::MAX };
        let (back, _) = Msg::decode(&read.to_vec().unwrap()).unwrap();
        assert_eq!(back, read);
        // A qid's every bit.
        let q = Qid::new(0xff, u32::MAX, u64::MAX);
        let (back, _) = Msg::decode(&Msg::Rattach { tag: 0, qid: q }.to_vec().unwrap()).unwrap();
        assert_eq!(back, Msg::Rattach { tag: 0, qid: q });
        assert!(q.is_dir());
        assert!(Qid::new(Qid::QTDIR | Qid::QTAPPEND, 0, 0).is_dir());
        assert!(!Qid::new(Qid::QTAPPEND, 0, 0).is_dir());
    }
    #[test]
    fn extended_messages_pin_the_oracle_wire_bytes() {
        let msg = Msg::Tstream {
            tag: 15,
            fid_handle: [1, 2, 3, 4, 5, 6, 7, 8],
            stream_id: 9,
            offset: 10,
            count: 4,
            flags: STREAM_DATA,
            data: b"abcd".to_vec(),
        };
        assert_eq!(
            hex(&msg.to_vec().unwrap()),
            "27000000840f000102030405060708090000000a00000000000000040000000400000061626364"
        );
        let msg = Msg::TleaseRevoke {
            tag: 0x8000,
            qid_path: 0x1122_3344_5566_7788,
            lease_gen: 2,
            target_mode: 2,
            num_blocks: 1,
            block_ranges: vec![0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff],
        };
        assert_eq!(
            hex(&msg.to_vec().unwrap()),
            "2400000086008088776655443322110200000000000000020100000000000000ffffffff"
        );
        let block = StreamParamBlock {
            stream_id: 0x0a0b_0c0d,
            offset: 0x1122_3344_5566_7788,
            count: 0x0102_0304,
            flags: 0x0102,
            reserved: 0,
        };
        let bytes = block.to_bytes();
        assert_eq!(bytes.len(), 20);
        assert_eq!(StreamParamBlock::from_bytes(&bytes), block);
    }

    fn tlease_revoke_bytes(num_blocks: u32, block_ranges: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&0x1122_3344_5566_7788u64.to_le_bytes());
        body.extend_from_slice(&2u64.to_le_bytes());
        body.push(2);
        body.extend_from_slice(&num_blocks.to_le_bytes());
        body.extend_from_slice(block_ranges);
        let mut bytes = Vec::with_capacity(HEADER_LEN + body.len());
        bytes.extend_from_slice(&((HEADER_LEN + body.len()) as u32).to_le_bytes());
        bytes.push(Type::TleaseRevoke.number());
        bytes.extend_from_slice(&0x8000u16.to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    #[test]
    fn lease_revoke_accepts_exact_block_ranges() {
        for (num_blocks, ranges) in [
            (0u32, vec![]),
            (1, vec![0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]),
            (2, vec![7; 16]),
        ] {
            let msg = Msg::TleaseRevoke {
                tag: 0x8000,
                qid_path: 0x1122_3344_5566_7788,
                lease_gen: 2,
                target_mode: 2,
                num_blocks,
                block_ranges: ranges.clone(),
            };
            let bytes = msg.to_vec().unwrap();
            assert_eq!(bytes, tlease_revoke_bytes(num_blocks, &ranges));
            assert_eq!(Msg::decode(&bytes), Some((msg, bytes.len())));
        }
    }

    #[test]
    fn lease_revoke_rejects_truncated_and_trailing_ranges() {
        for (num_blocks, ranges) in [
            (0u32, vec![0]),
            (1, vec![]),
            (1, vec![0; 7]),
            (1, vec![0; 9]),
            (2, vec![0; 15]),
            (2, vec![0; 17]),
        ] {
            let bytes = tlease_revoke_bytes(num_blocks, &ranges);
            assert!(Msg::decode(&bytes).is_none(), "decode {num_blocks}/{ranges:?}");
            let msg = Msg::TleaseRevoke {
                tag: 0x8000,
                qid_path: 0x1122_3344_5566_7788,
                lease_gen: 2,
                target_mode: 2,
                num_blocks,
                block_ranges: ranges.clone(),
            };
            assert!(msg.encode_body_vec().is_none(), "encode_body {num_blocks}/{ranges:?}");
            assert!(msg.encoded_size().is_none(), "encoded_size {num_blocks}/{ranges:?}");
            assert!(msg.to_vec().is_none(), "to_vec {num_blocks}/{ranges:?}");
        }
    }

    #[test]
    fn lease_revoke_rejects_overflowing_block_count() {
        let bytes = tlease_revoke_bytes(u32::MAX, &[0; 8]);
        assert!(Msg::decode(&bytes).is_none());
        let msg = Msg::TleaseRevoke {
            tag: 0x8000,
            qid_path: 0x1122_3344_5566_7788,
            lease_gen: 2,
            target_mode: 2,
            num_blocks: u32::MAX,
            block_ranges: vec![0; 8],
        };
        assert!(msg.encode_body_vec().is_none());
        assert!(msg.to_vec().is_none());
    }

    #[test]
    fn tlv_records_round_trip_and_pin_the_oracle_layout() {
        use crate::tlv::*;
        let exts = Exts {
            deadline: Some(0x0102_0304_0506_0708),
            qid_volatility: Some(QidVolatility {
                class: 0x40,
                lease_gen: 0x1122_3344_5566_7788,
                granted_mode: 2,
            }),
            stream_prio: Some((2u32 << 30) | 4096),
            obinary: true,
            ..Exts::default()
        };
        let mut bytes = Vec::new();
        encode(&exts, &mut bytes);
        assert_eq!(hex(&bytes), "0000080008070605040302010000000002000a0040887766554433221102000003000400001000800400000000000000");
        let back = parse(exts.mask(), &bytes).unwrap();
        assert_eq!(back, exts);
        assert_eq!(stream_prio_parts(exts.stream_prio.unwrap()), (2, 4096));
        // A deadline of zero is already expired.
        let mut bad = bytes.clone();
        bad[4..12].fill(0);
        assert!(parse(EXT_DEADLINE, &bad[..16]).is_err());
        // Unknown mandatory bits fail closed.
        assert!(parse(0x0080, &[]).is_err());
    }

    fn ras_event_sample() -> RasEvent {
        RasEvent {
            event_kind: RasEventKind::TaskMigration,
            severity: RasSeverity::Warning,
            affected_id: 0x1122_3344,
            source_node_id: [
                0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
                0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
            ],
            event_seq: 0x0102_0304_0506_0708,
            timestamp_ns: 0x1011_1213_1415_1617,
            eta_ns: 0x2021_2223_2425_2627,
            pid: 0x3132_3334,
            proc_gen: 0x4041_4243_4445_4647,
        }
    }

    fn ras_event_body(event: &RasEvent) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(event.event_kind as u16).to_le_bytes());
        body.push(event.severity as u8);
        body.push(0);
        body.extend_from_slice(&event.affected_id.to_le_bytes());
        body.extend_from_slice(&event.source_node_id);
        body.extend_from_slice(&event.event_seq.to_le_bytes());
        body.extend_from_slice(&event.timestamp_ns.to_le_bytes());
        body.extend_from_slice(&event.eta_ns.to_le_bytes());
        body.extend_from_slice(&event.pid.to_le_bytes());
        body.extend_from_slice(&event.proc_gen.to_le_bytes());
        body
    }

    #[test]
    fn ras_fault_event_and_ack_wire_bytes_are_exact_little_endian() {
        let event = ras_event_sample();
        let body = ras_event_body(&event);
        assert_eq!(body.len(), RAS_EVENT_BODY_LEN);
        assert_eq!(event.encode().to_vec(), body);
        assert_eq!(RasEvent::decode(&body), Ok(event));

        let frame = Msg::TfaultEvent { tag: 0x8000, event }.to_vec().unwrap();
        assert_eq!(frame.len(), HEADER_LEN + RAS_EVENT_BODY_LEN);
        assert_eq!(frame[4], 140);
        assert_eq!(&frame[5..7], &[0x00, 0x80]);
        assert_eq!(&frame[7..], &body[..]);
        assert_eq!(Msg::decode(&frame), Some((Msg::TfaultEvent { tag: 0x8000, event }, frame.len())));

        let ack = RasAck { event_seq: 0x0102_0304_0506_0708, status: RasAckStatus::Stale };
        let ack_body = ack.encode();
        assert_eq!(ack_body.len(), RFAULT_ACK_BODY_LEN);
        assert_eq!(ack_body, [8, 7, 6, 5, 4, 3, 2, 1, 2]);
        assert_eq!(RasAck::decode(&ack_body), Ok(ack));
        let frame = Msg::RfaultAck { tag: 0xfffe, ack }.to_vec().unwrap();
        assert_eq!(frame.len(), HEADER_LEN + RFAULT_ACK_BODY_LEN);
        assert_eq!(frame[4], 141);
        assert_eq!(&frame[5..7], &[0xfe, 0xff]);
        assert_eq!(Msg::decode(&frame), Some((Msg::RfaultAck { tag: 0xfffe, ack }, frame.len())));
    }

    #[test]
    fn ras_codec_and_fcall_validation_refuses_malformed_bodies() {
        let event = ras_event_sample();
        let body = ras_event_body(&event);
        assert!(RasEvent::decode(&body[..RAS_EVENT_BODY_LEN - 1]).is_err());
        let mut long = body.clone();
        long.push(0);
        assert!(RasEvent::decode(&long).is_err());

        let mut bad_kind = body.clone();
        bad_kind[0..2].copy_from_slice(&0u16.to_le_bytes());
        assert_eq!(RasEvent::decode(&bad_kind), Err("ras: invalid event kind"));
        bad_kind[0..2].copy_from_slice(&6u16.to_le_bytes());
        assert_eq!(RasEvent::decode(&bad_kind), Err("ras: invalid event kind"));

        let mut bad_severity = body.clone();
        bad_severity[2] = 4;
        assert_eq!(RasEvent::decode(&bad_severity), Err("ras: invalid severity"));

        let mut bad_reserved = body.clone();
        bad_reserved[3] = 1;
        assert_eq!(RasEvent::decode(&bad_reserved), Err("ras: reserved event byte is nonzero"));

        let mut bad_pid = body.clone();
        bad_pid[48..52].copy_from_slice(&u32::MAX.to_le_bytes());
        bad_pid[52..60].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(
            RasEvent::decode(&bad_pid),
            Err("ras: non-process event carries a process generation")
        );
        let nonproc = RasEvent { pid: RAS_NO_PID, proc_gen: 0, ..event };
        assert_eq!(RasEvent::decode(&nonproc.encode()), Ok(nonproc));

        let mut bad_ack_len = vec![0u8; RFAULT_ACK_BODY_LEN - 1];
        assert_eq!(RasAck::decode(&bad_ack_len), Err("ras: ack body is not 9 bytes"));
        bad_ack_len.push(0);
        bad_ack_len.push(0);
        assert!(RasAck::decode(&bad_ack_len).is_err());
        let mut bad_ack = vec![0u8; RFAULT_ACK_BODY_LEN];
        bad_ack[8] = 3;
        assert_eq!(RasAck::decode(&bad_ack), Err("ras: invalid ack status"));

        // The message codec applies the same checks and exact body lengths.
        let mut frame = Msg::TfaultEvent { tag: 0x8000, event }.to_vec().unwrap();
        assert_eq!(Msg::decode(&frame).unwrap().0.tag(), 0x8000);
        frame.push(0);
        let size = (frame.len() as u32).to_le_bytes();
        frame[..4].copy_from_slice(&size);
        assert!(Msg::decode(&frame).is_none(), "trailing event body byte rejected");
        let mut truncated = Msg::TfaultEvent { tag: 0x8000, event }.to_vec().unwrap();
        truncated.pop();
        let size = (truncated.len() as u32).to_le_bytes();
        truncated[..4].copy_from_slice(&size);
        assert!(Msg::decode(&truncated).is_none(), "truncated event body rejected");

        let invalid = RasEvent { pid: RAS_NO_PID, proc_gen: 9, ..event };
        assert!(invalid.validate().is_err());
        for tag in [0u16, 0x7fff, 0xffff] {
            let msg = Msg::TfaultEvent { tag, event };
            assert!(msg.encoded_size().is_none(), "event tag {tag:#x}");
            let mut bytes = Msg::TfaultEvent { tag: 0x8000, event }.to_vec().unwrap();
            bytes[5..7].copy_from_slice(&tag.to_le_bytes());
            assert!(Msg::decode(&bytes).is_none(), "event tag {tag:#x}");
            let ack_msg = Msg::RfaultAck {
                tag,
                ack: RasAck { event_seq: 1, status: RasAckStatus::Accepted },
            };
            assert!(ack_msg.encoded_size().is_none(), "ack tag {tag:#x}");
            let mut bytes = Msg::RfaultAck {
                tag: 0x8000,
                ack: RasAck { event_seq: 1, status: RasAckStatus::Accepted },
            }
            .to_vec()
            .unwrap();
            bytes[5..7].copy_from_slice(&tag.to_le_bytes());
            assert!(Msg::decode(&bytes).is_none(), "ack tag {tag:#x}");
        }
        assert!(!is_server_callback_tag(0x7fff));
        assert!(is_server_callback_tag(0x8000));
        assert!(is_server_callback_tag(0xfffe));
        assert!(!is_server_callback_tag(0xffff));
    }

}


#[cfg(test)]
mod p1_ack_tests {
    use super::*;

    #[test]
    fn tack_and_rack_codecs_and_tag_rules() {
        assert_eq!(Type::from_u8(TACK), Some(Type::Tack));
        assert_eq!(Type::from_u8(RACK), Some(Type::Rack));
        assert_eq!(Type::Tack.number(), 142);
        assert_eq!(Type::Rack.number(), 143);
        assert_eq!(Type::Tack.name(), "Tack");
        assert_eq!(Type::Rack.name(), "Rack");
        assert_eq!(Msg::Tack { tag: NOTAG }.to_vec().unwrap().len(), 7);
        assert_eq!(Msg::Rack { tag: NOTAG }.to_vec().unwrap().len(), 7);
        assert_eq!(Msg::decode_body(TACK, NOTAG, &[]), Some(Msg::Tack { tag: NOTAG }));
        assert_eq!(Msg::decode_body(RACK, NOTAG, &[]), Some(Msg::Rack { tag: NOTAG }));
        assert!(Msg::decode_body(TACK, NOTAG, &[0]).is_none());
        assert!(Msg::decode_body(RACK, NOTAG, &[0]).is_none());
        assert!(notag_legal_for(Type::Tack, 0) == false);
        assert!(notag_legal_for(Type::Tack, FEAT_SACK_NACK));
        assert!(notag_legal_for(Type::Rack, FEAT_SACK_NACK));
        assert!(validate_tag(Type::Tack, NOTAG, FEAT_SACK_NACK).is_ok());
        assert!(validate_tag(Type::Tack, NOTAG, FEAT_DATAGRAM_WINDOW).is_err());
        assert!(validate_tag(Type::Tack, 7, FEAT_SACK_NACK).is_err());
        assert!(validate_tag(Type::Rack, NOTAG, 0).is_err());
        assert!(validate_tag(Type::Tread, NOTAG, 0).is_ok());
        assert!(validate_tag(Type::Tattach, NOTAG, 0).is_err());
    }
}

#[cfg(test)]
mod p5a_sync_tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn tsync_and_rsync_codecs_pin_exact_wire_bytes_and_tags() {
        assert_eq!(TSYNC, 144);
        assert_eq!(RSYNC, 145);
        assert_eq!(Type::from_u8(TSYNC), Some(Type::Tsync));
        assert_eq!(Type::from_u8(RSYNC), Some(Type::Rsync));
        assert_eq!(Type::Tsync.number(), 144);
        assert_eq!(Type::Rsync.number(), 145);
        assert_eq!(Type::Tsync.name(), "Tsync");
        assert_eq!(Type::Rsync.name(), "Rsync");
        assert!(Type::Tsync.is_request());
        assert_eq!(Type::Tsync.reply(), Some(Type::Rsync));
        assert!(!Type::Rsync.is_request());
        assert_eq!(Type::Rsync.reply(), None);

        let generation = 0x0102_0304_0506_0708u64;
        let msg = Msg::Tsync { tag: 0x1234, lease_generation: generation };
        let bytes = msg.to_vec().unwrap();
        assert_eq!(bytes.len(), HEADER_LEN + 8);
        assert_eq!(hex(&bytes), "0f0000009034120807060504030201");
        assert_eq!(Msg::decode(&bytes), Some((msg.clone(), bytes.len())));
        assert_eq!(
            Msg::decode_body(TSYNC, 0x1234, &generation.to_le_bytes()),
            Some(msg.clone())
        );
        assert!(Msg::decode_body(TSYNC, 0x1234, &generation.to_le_bytes()[..7]).is_none());
        let mut long = generation.to_le_bytes().to_vec();
        long.push(0);
        assert!(Msg::decode_body(TSYNC, 0x1234, &long).is_none());

        let reply = Msg::Rsync { tag: 0x1234 };
        let bytes = reply.to_vec().unwrap();
        assert_eq!(bytes.len(), HEADER_LEN);
        assert_eq!(hex(&bytes), "07000000913412");
        assert_eq!(Msg::decode(&bytes), Some((reply.clone(), bytes.len())));
        assert_eq!(Msg::decode_body(RSYNC, 0x1234, &[]), Some(reply));
        assert!(Msg::decode_body(RSYNC, 0x1234, &[0]).is_none());

        assert!(validate_tag(Type::Tsync, 0x1234, FEAT_BURST_FENCED_WRITES).is_ok());
        assert!(validate_tag(Type::Rsync, 0x1234, FEAT_BURST_FENCED_WRITES).is_ok());
        assert!(validate_tag(Type::Tsync, 0x1234, 0).is_err());
        assert!(validate_tag(Type::Rsync, 0x1234, 0).is_err());
        assert!(validate_tag(Type::Tsync, NOTAG, FEAT_BURST_FENCED_WRITES).is_err());
        assert!(validate_tag(Type::Rsync, NOTAG, FEAT_BURST_FENCED_WRITES).is_err());
        assert!(!notag_legal_for(Type::Tsync, FEAT_BURST_FENCED_WRITES));
        assert!(!notag_legal_for(Type::Rsync, FEAT_BURST_FENCED_WRITES));
        let mut tagged = Msg::Tsync { tag: 1, lease_generation: 2 };
        tagged.set_tag(0xbeef);
        assert_eq!(tagged.tag(), 0xbeef);
        assert_eq!(tagged.kind(), Type::Tsync);
    }

    #[test]
    fn lease_ack_status_accepts_only_zero_and_rejects_other_bytes() {
        assert_eq!(LEASE_ACK_ACCEPTED, 0);
        assert_eq!(LeaseAckStatus::Accepted.as_u8(), LEASE_ACK_ACCEPTED);
        assert_eq!(LeaseAckStatus::from_u8(LEASE_ACK_ACCEPTED), Some(LeaseAckStatus::Accepted));
        assert_eq!(validate_lease_ack_status(0), Ok(LeaseAckStatus::Accepted));
        let valid = Msg::RleaseAck {
            tag: 0x8000,
            qid_path: 2,
            lease_gen: 3,
            client_status: LeaseAckStatus::Accepted.as_u8(),
        };
        let bytes = valid.to_vec().expect("accepted status encodes");
        assert_eq!(bytes.last(), Some(&LEASE_ACK_ACCEPTED));
        assert_eq!(Msg::decode(&bytes), Some((valid, bytes.len())));
        for status in [1u8, 2, 3, 0x80, 0xff] {
            assert!(validate_lease_ack_status(status).is_err(), "status {status:#x}");
            assert_eq!(LeaseAckStatus::from_u8(status), None);
            let invalid =
                Msg::RleaseAck { tag: 0x8000, qid_path: 2, lease_gen: 3, client_status: status };
            let bytes = invalid.to_vec().expect("invalid fixture encodes for decode validation");
            assert_eq!(bytes.last(), Some(&status));
        }
    }
}
