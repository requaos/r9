use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};

use crate::ext::{decode_ext_msg, encode_ext_msg, HAS_PAYLOAD};
use crate::fcall::{
    EXT_HEADER_LEN, EXT_IO_HDR_SZ, FEAT_BURST_FENCED_WRITES, FEAT_DATAGRAM_WINDOW, FEAT_KNOWN,
    FEAT_MULTIPATH, FEAT_OPERATION_ID, FEAT_RAS_CALLBACKS, FEAT_SACK_NACK, FID_CURRENT,
    HEADER_LEN, IO_HDR_SZ, Msg, NOFID, Qid, RAS_EVENT_BODY_LEN, RasAck, RasAckStatus, RasEvent,
    STREAM_CREDIT, STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ, STREAM_OPEN_WRITE, VERSION,
    VERSION_EXTENDED, VolatilityClass, is_server_callback_tag, validate_lease_ack_status,
};
use crate::journal::{
    BeginOutcome, LookupOutcome, OperationJournal, OperationKey, ReconcileOutcome,
};
use crate::operation::{
    OperationClass, ERR_INVALID, ERR_UNSUPPORTED, canonical_compound, canonical_generic,
    canonical_open, canonical_remove, canonical_write, classify_compound_ops, classify_message,
    fingerprint, validate_operation_record,
};
use crate::frame::{read_message, write_message};
use crate::stat::{DMDIR, Stat};
use crate::tlv::{Exts, LeaseFence, LeaseFenceError, QidVolatility};

/// A handler's answer: the value, or the words of the refusal — an
/// `Rerror`'s `ename`.
pub type Result<T, E = String> = std::result::Result<T, E>;

/// `OREAD`.
pub const OREAD: u8 = 0;
/// `OWRITE`.
pub const OWRITE: u8 = 1;
/// `ORDWR`.
pub const ORDWR: u8 = 2;
/// `OEXEC`.
pub const OEXEC: u8 = 3;
/// `OTRUNC`.
pub const OTRUNC: u8 = 16;
/// `OCEXEC`.
pub const OCEXEC: u8 = 32;
/// `ORCLOSE`.
pub const ORCLOSE: u8 = 64;

/// Maximum operations in one `Tcompound` script.
pub const MAX_COMPOUND_OPS: usize = 16;
/// `Rcompound.status` values.
pub const COMPOUND_OK: u16 = 0;
pub const COMPOUND_EINVAL: u16 = 22;
pub const COMPOUND_ENOENT: u16 = 2;
pub const COMPOUND_EIO: u16 = 5;
/// The default stream credit ceiling when a handler grants none.
pub const STREAM_DEFAULT_CREDIT: u32 = 256 * 1024;
/// The BulkPage priority tier in `EXT_STREAM_PRIO`.
pub const STREAM_TIER_BULK: u32 = 2;
const BULK_BATCH_BYTES: usize = 8 * 4096;

/// What a server is allowed to do with a fid: the donor's `A…` bits.
const AREAD: u8 = 1;
const AWRITE: u8 = 2;
const AEXEC: u8 = 4;

/// The per-open format state negotiated by `EXT_OBINARY` on `Topen`/`Tcreate`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OpenFormat {
    /// The protocol's default textual view.
    #[default]
    Ascii,
    /// The `EXT_OBINARY` binary view selected at open time.
    Binary,
}

/// A versioned, bounds-checked binary `/proc/<pid>/status` payload (OBIN-01).
#[allow(dead_code)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BinaryProcStatus {
    pub pid: u32,
    pub proc_gen: u64,
    pub basepri: u32,
    pub pri: u32,
    pub name: Vec<u8>,
    pub user: Vec<u8>,
    pub state: Vec<u8>,
}

/// `BinaryProcStatus` magic.
pub const BINARY_STATUS_MAGIC: [u8; 8] = *b"R9PSTAT1";
/// The initial binary status wire version.
pub const BINARY_STATUS_VERSION: u16 = 1;
const BINARY_STATUS_HDR_LEN: usize = 44;

#[allow(dead_code)]
impl BinaryProcStatus {
    /// Encode the versioned bounds-checked status record.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let name_len = u16::try_from(self.name.len()).ok()?;
        let user_len = u16::try_from(self.user.len()).ok()?;
        let state_len = u16::try_from(self.state.len()).ok()?;
        let total = BINARY_STATUS_HDR_LEN
            .checked_add(self.name.len())?
            .checked_add(self.user.len())?
            .checked_add(self.state.len())?;
        let total = u32::try_from(total).ok()?;
        let mut out = Vec::with_capacity(total as usize);
        out.extend_from_slice(&BINARY_STATUS_MAGIC);
        out.extend_from_slice(&BINARY_STATUS_VERSION.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&total.to_le_bytes());
        out.extend_from_slice(&self.pid.to_le_bytes());
        out.extend_from_slice(&self.proc_gen.to_le_bytes());
        out.extend_from_slice(&self.basepri.to_le_bytes());
        out.extend_from_slice(&self.pri.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&user_len.to_le_bytes());
        out.extend_from_slice(&state_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&self.name);
        out.extend_from_slice(&self.user);
        out.extend_from_slice(&self.state);
        Some(out)
    }

    /// Decode and validate an exact versioned binary status record.
    pub fn decode(buf: &[u8]) -> Result<BinaryProcStatus, &'static str> {
        if buf.len() < BINARY_STATUS_HDR_LEN {
            return Err("status: truncated header");
        }
        if buf[0..8] != BINARY_STATUS_MAGIC {
            return Err("status: bad magic");
        }
        let version = u16::from_le_bytes([buf[8], buf[9]]);
        if version != BINARY_STATUS_VERSION {
            return Err("status: unsupported version");
        }
        if u16::from_le_bytes([buf[10], buf[11]]) != 0 {
            return Err("status: nonzero reserved field");
        }
        let total = u32::from_le_bytes(buf[12..16].try_into().expect("4")) as usize;
        if total != buf.len() {
            return Err("status: length mismatch");
        }
        if u16::from_le_bytes([buf[42], buf[43]]) != 0 {
            return Err("status: nonzero reserved field");
        }
        let pid = u32::from_le_bytes(buf[16..20].try_into().expect("4"));
        let proc_gen = u64::from_le_bytes(buf[20..28].try_into().expect("8"));
        let basepri = u32::from_le_bytes(buf[28..32].try_into().expect("4"));
        let pri = u32::from_le_bytes(buf[32..36].try_into().expect("4"));
        let name_len = u16::from_le_bytes([buf[36], buf[37]]) as usize;
        let user_len = u16::from_le_bytes([buf[38], buf[39]]) as usize;
        let state_len = u16::from_le_bytes([buf[40], buf[41]]) as usize;
        let expected = BINARY_STATUS_HDR_LEN
            .checked_add(name_len)
            .and_then(|n| n.checked_add(user_len))
            .and_then(|n| n.checked_add(state_len))
            .ok_or("status: length overflow")?;
        if expected != buf.len() {
            return Err("status: field lengths disagree with body");
        }
        let mut at = BINARY_STATUS_HDR_LEN;
        let name = buf[at..at + name_len].to_vec();
        at += name_len;
        let user = buf[at..at + user_len].to_vec();
        at += user_len;
        let state = buf[at..at + state_len].to_vec();
        Ok(BinaryProcStatus { pid, proc_gen, basepri, pri, name, user, state })
    }
}

/// A fid as the loop keeps it — the donor's `Fid`, with what a handler
/// may read and what it may keep.
pub struct Fid<A> {
    /// The fid's number, as the client named it.
    pub number: u32,
    /// Where the fid is: the qid of its attach, its last walk, its open
    /// or its create.
    pub qid: Qid,
    /// The open mode, or -1 for a fid not open.
    pub omode: i8,
    /// The user who attached the fid.
    pub uid: Vec<u8>,
    /// How far a directory read has gone: what the next one must ask for.
    pub diroffset: i64,
    /// The handler's own: whatever it keeps for this fid, handed back
    /// when the fid goes.
    pub aux: Option<A>,
    /// The format selected at open/create time by `EXT_OBINARY`.
    pub format: OpenFormat,
}

impl<A> Fid<A> {
    /// A fid as `allocfid` makes one: not open, nowhere.
    pub fn new(number: u32) -> Fid<A> {
        Fid {
            number,
            qid: Qid::default(),
            omode: -1,
            uid: Vec::new(),
            diroffset: 0,
            aux: None,
            format: OpenFormat::Ascii,
        }
    }

    /// The low two bits of the open mode: which of read, write and exec
    /// the fid was opened for.
    pub fn access(&self) -> u8 {
        (self.omode & 3) as u8
    }

    /// Whether the fid is open.
    pub fn is_open(&self) -> bool {
        self.omode != -1
    }

    /// Whether this open fid selected the binary view.
    pub fn is_binary(&self) -> bool {
        self.format == OpenFormat::Binary
    }
}

const CALLBACK_TAG_FIRST: u16 = 0x8000;
const CALLBACK_TAG_LAST: u16 = 0xFFFE;

struct CallbackState {
    next_tag: u16,
    pending: VecDeque<Msg>,
}

/// A server-pushed `Tlease_revoke` queue.  A handler keeps one clone and
/// pushes callbacks; `serve` (or [`Server::drain_callbacks`]) drains it
/// and writes the frames under callback tags `0x8000..=0xFFFE`.
#[derive(Clone)]
pub struct CallbackQueue {
    inner: Arc<Mutex<CallbackState>>,
}

impl Default for CallbackQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl CallbackQueue {
    pub fn new() -> CallbackQueue {
        CallbackQueue {
            inner: Arc::new(Mutex::new(CallbackState {
                next_tag: CALLBACK_TAG_FIRST,
                pending: VecDeque::new(),
            })),
        }
    }

    pub fn push_lease_revoke(
        &self,
        qid_path: u64,
        lease_gen: u64,
        target_mode: u8,
        ranges: &[(u32, u32)],
    ) -> u16 {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tag = state.next_tag;
        state.next_tag = if tag >= CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
        let mut block_ranges = Vec::with_capacity(ranges.len() * 8);
        for (start, end) in ranges {
            block_ranges.extend_from_slice(&start.to_le_bytes());
            block_ranges.extend_from_slice(&end.to_le_bytes());
        }
        state.pending.push_back(Msg::TleaseRevoke {
            tag,
            qid_path,
            lease_gen,
            target_mode,
            num_blocks: ranges.len() as u32,
            block_ranges,
        });
        tag
    }

    /// Queue one server-pushed `Tfault_event` under the next callback tag.
    pub fn push_ras_event(&self, event: RasEvent) -> u16 {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let tag = state.next_tag;
        state.next_tag = if tag >= CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
        state.pending.push_back(Msg::TfaultEvent { tag, event });
        tag
    }

    /// Invalidate every block of one qid.
    pub fn push_whole_file_revoke(&self, qid_path: u64, lease_gen: u64, target_mode: u8) -> u16 {
        self.push_lease_revoke(qid_path, lease_gen, target_mode, &[(0, u32::MAX)])
    }

    pub fn push(&self, msg: Msg) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pending.push_back(msg);
    }

    pub fn drain(&self) -> Vec<Msg> {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.pending.drain(..).collect()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pending.is_empty()
    }
}

/// A 9P server: the donor's `Srv`'s functions, one a method.  Each is
/// called after the loop's own checks, with the fid as the loop keeps
/// it; each answers the reply's fields or the words of a refusal.
pub trait Handler {
    /// What a fid carries for the handler: its [`Fid::aux`].
    type Aux;

    /// The name a message of the server's own begins with — the donor's
    /// `argv0`.
    fn name(&self) -> &str {
        "r9-9p"
    }

    /// `Tauth` for `uname` at `aname`: the new fid's, to keep something
    /// in, and the qid of the authentication file.
    fn auth(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let _ = (fid, uname, aname);
        Err(format!("{}: authentication not required", self.name()))
    }

    /// `Tattach`: where the fid begins.  The qid answered is the
    /// reply's and becomes the fid's.
    fn attach(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> Result<Qid>;

    /// A walk to a new fid: the handler's copy of what it kept for the
    /// old one.  The new fid's qid and uid are already the old's.
    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> Result<()> {
        let _ = (from, to);
        Ok(())
    }

    /// One element of a walk: the qid the fid has after the step, which
    /// becomes its.  A refusal leaves it where it was.
    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> Result<Qid>;

    /// `Topen`: the qid answered and the iounit.
    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> Result<(Qid, u32)> {
        let _ = mode;
        Ok((fid.qid, 0))
    }

    /// `Tcreate`: the new file's qid and the iounit.
    fn create(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        name: &[u8],
        perm: u32,
        mode: u8,
    ) -> Result<(Qid, u32)> {
        let _ = (fid, name, perm, mode);
        Err("create prohibited".into())
    }

    /// `Tread`: fill `buf` with what the fid has at `offset`, and say how
    /// much.  `buf` is as long as the count the loop allows.
    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> Result<usize>;

    /// `Twrite`: take `data` at `offset`, and say how much.
    fn write(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, data: &[u8]) -> Result<u32>;

    /// `Tremove`.  The fid is already gone from the loop's table.
    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> Result<()> {
        let _ = fid;
        Err("remove prohibited".into())
    }

    /// `Tstat`: the record.
    fn stat(&mut self, fid: &Fid<Self::Aux>) -> Result<Stat> {
        let _ = fid;
        Err("stat prohibited".into())
    }

    /// Whether the server takes [`Handler::wstat`].
    fn has_wstat(&self) -> bool {
        false
    }

    /// `Twstat`: `stat` is the record read, its "don't touch" values as
    /// they came, and whole by the donor's rules.
    fn wstat(&mut self, fid: &mut Fid<Self::Aux>, stat: &Stat) -> Result<()> {
        let _ = (fid, stat);
        Err("wstat prohibited".into())
    }

    /// A fid went — clunked, removed, refused at its attach or its walk,
    /// or left when the conversation ended.
    fn clunked(&mut self, fid: Fid<Self::Aux>) {
        let _ = fid;
    }

    /// The conversation ended: end of file on the connection.
    fn ended(&mut self) {}

    /// The volatility class for a fid.  The default is the conservative
    /// `Volatile`: never cache unless the server says otherwise.
    fn volatility(&self, _fid: &Fid<Self::Aux>) -> VolatilityClass {
        VolatilityClass::Volatile
    }

    /// Whether `Tstream`/`Rstream` traffic is accepted for this fid.  A
    /// marked fid's `Ropen`/`Rcreate` carries `EXT_STREAM_PRIO`.
    fn stream_marked(&self, _fid: &Fid<Self::Aux>) -> bool {
        false
    }

    /// Open a stream on an open fid; returns the initial byte-credit window.
    fn stream_open(
        &mut self,
        _fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        _flags: u16,
        _offset: u64,
    ) -> Result<u32> {
        Ok(0)
    }

    /// Read one stream chunk at `offset` (at most `count` bytes).
    fn stream_read(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        offset: u64,
        count: u32,
        _deadline_ns: Option<u64>,
    ) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; count as usize];
        let offset = i64::try_from(offset).map_err(|_| "bad offset".to_string())?;
        let n = self.read(fid, offset, &mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// Write one stream chunk at `offset`; returns the accepted byte count.
    fn stream_write(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        offset: u64,
        data: &[u8],
        _deadline_ns: Option<u64>,
    ) -> Result<u32> {
        let offset = i64::try_from(offset).map_err(|_| "bad offset".to_string())?;
        self.write(fid, offset, data)
    }

    /// Replenish or query a stream's credit window; returns the new window.
    fn stream_credit(
        &mut self,
        _fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        count: u32,
    ) -> Result<u32> {
        Ok(count)
    }

    /// Finish one stream.
    fn stream_fin(&mut self, _fid: &mut Fid<Self::Aux>, _stream_id: u32) -> Result<()> {
        Ok(())
    }

    /// The handler's server callback queue, when it pushes lease revokes.
    fn callback_queue(&self) -> Option<CallbackQueue> {
        None
    }

    /// The authenticated pooled client id for this session, when known.
    fn authenticated_client_id(&self) -> Option<u32> {
        None
    }

    /// The current lease generation for `fid`, when the handler tracks leases.
    fn lease_generation(&self, _fid: &Fid<Self::Aux>) -> Option<u64> {
        None
    }

    /// The client id owning `fid`'s current lease, when the handler tracks it.
    fn lease_owner(&self, _fid: &Fid<Self::Aux>) -> Option<u32> {
        None
    }

    /// Validate one `EXT_LEASE_FENCE` before a fenced write or stream batch.
    fn validate_fence(
        &mut self,
        fid: &Fid<Self::Aux>,
        fence: LeaseFence,
        current_generation: Option<u64>,
    ) -> Result<(), String> {
        validate_lease_fence(
            fence,
            self.authenticated_client_id(),
            current_generation,
            self.lease_owner(fid),
        )
        .map_err(str::to_string)
    }

    /// Validate a `Tsync` lease generation before the sync hook.
    fn validate_sync_generation(
        &mut self,
        fid: &Fid<Self::Aux>,
        lease_generation: u64,
        current_generation: Option<u64>,
    ) -> Result<(), String> {
        validate_sync_generation(
            lease_generation,
            current_generation,
            self.lease_owner(fid),
            self.authenticated_client_id(),
        )
        .map_err(str::to_string)
    }

    /// `Tsync`: durably commit `fid` at `lease_generation`.
    fn sync(&mut self, _fid: &mut Fid<Self::Aux>, _lease_generation: u64) -> Result<()> {
        Err("sync unsupported".into())
    }

    /// Whether this handler implements the operation-ID idempotency /
    /// reconciliation contract for AEAD mutations.
    fn operation_idempotent(&self) -> bool {
        false
    }

    /// Reserve a backend association before applying the mutation effect.
    fn begin_operation(
        &mut self,
        _key: &OperationKey,
        _backend_token: [u8; 16],
        _canonical: &[u8],
    ) -> Result<()> {
        Err(ERR_UNSUPPORTED.into())
    }

    /// Record the applied semantic reply atomically.
    fn finish_operation(
        &mut self,
        _key: &OperationKey,
        _reply_type: u8,
        _semantic_reply: &[u8],
    ) -> Result<()> {
        Err(ERR_UNSUPPORTED.into())
    }

    /// Authoritatively reconcile an unresolved operation.
    fn reconcile_operation(&mut self, _key: &OperationKey) -> ReconcileOutcome {
        ReconcileOutcome::RetryLater
    }

    /// The client acknowledged a `Tlease_revoke`.
    fn lease_acked(&mut self, _qid_path: u64, _lease_gen: u64, _client_status: u8) {}

    /// The client acknowledged a correlated `Tfault_event`.
    fn ras_acked(&mut self, _tag: u16, _event_seq: u64, _client_status: u8) {}
}

#[derive(Clone, Copy, Debug)]
struct StreamRuntime {
    fid: u32,
    qid_path: u64,
    readable: bool,
    writable: bool,
    ceiling: u32,
    credit: u32,
    committed: u64,
}

fn lease_gen_value(map: &mut BTreeMap<u64, u64>, qid_path: u64, class: VolatilityClass) -> u64 {
    if class == VolatilityClass::Leased {
        *map.entry(qid_path).or_insert(1)
    } else {
        0
    }
}

/// Validate one `EXT_LEASE_FENCE` against the authenticated client, current
/// lease generation, and lease owner when known.
pub fn validate_lease_fence(
    fence: LeaseFence,
    authenticated_client: Option<u32>,
    current_generation: Option<u64>,
    lease_owner: Option<u32>,
) -> Result<(), &'static str> {
    fence
        .validate(authenticated_client, current_generation, lease_owner)
        .map_err(LeaseFenceError::ename)
}

/// Validate a `Tsync` lease generation against the current generation and
/// lease owner when the handler tracks them.
pub fn validate_sync_generation(
    lease_generation: u64,
    current_generation: Option<u64>,
    lease_owner: Option<u32>,
    authenticated_client: Option<u32>,
) -> Result<(), &'static str> {
    if let Some(current) = current_generation {
        if lease_generation < current {
            return Err("stale lease generation");
        }
        if lease_generation > current {
            return Err("invalid lease generation");
        }
    }
    if let Some(owner) = lease_owner {
        match authenticated_client {
            Some(client) if client == owner => {}
            _ => return Err("permission denied"),
        }
    }
    Ok(())
}

fn stream_mark_exts<H: Handler>(msize: usize, handler: &H, fid: &Fid<H::Aux>, exts: &mut Exts) {
    if handler.stream_marked(fid) {
        let credit = (msize as u32).min(0x3fff_ffff).max(1);
        exts.stream_prio = Some((STREAM_TIER_BULK << 30) | credit);
    }
}

fn feature_dependency_closure(mut mask: u32) -> u32 {
    mask &= FEAT_KNOWN;
    loop {
        let before = mask;
        if mask & FEAT_SACK_NACK != 0 && mask & FEAT_DATAGRAM_WINDOW == 0 {
            mask &= !FEAT_SACK_NACK;
        }
        if mask & FEAT_MULTIPATH != 0
            && mask & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                != (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
        {
            mask &= !FEAT_MULTIPATH;
        }
        if mask == before {
            return mask;
        }
    }
}

fn negotiate_features(client_offer: u32, server_supported: u32) -> u32 {
    feature_dependency_closure(client_offer & server_supported)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PendingServerCallback {
    LeaseRevoke,
    RasEvent { event_seq: u64 },
}

/// A synchronous server's state across messages: the fid table and the
/// negotiated msize, without the socket loop.
pub struct Server<H: Handler> {
    msize: usize,
    fids: BTreeMap<u32, Fid<H::Aux>>,
    extended: bool,
    epoch: u16,
    features: u32,
    supported_features: u32,
    streams: BTreeMap<u32, StreamRuntime>,
    lease_gens: BTreeMap<u64, u64>,
    pending_callbacks: BTreeMap<u16, PendingServerCallback>,
    callbacks: VecDeque<Msg>,
    next_cb_tag: u16,
    export_id: [u8; 16],
    logical_session_id: [u8; 16],
    session_version: u64,
    journal: OperationJournal,
}

impl<H: Handler> Default for Server<H> {
    fn default() -> Self {
        Self::new()
    }
}

impl<H: Handler> Server<H> {
    /// A fresh server: lib9p's default 16 KiB plus a head's room.
    pub fn new() -> Self {
        Self::with_msize((16 * 1024 + IO_HDR_SZ) as u32)
    }

    /// A fresh server continuing a session whose 9P2000.aead bootstrap
    /// negotiated `msize`; no further `Tversion` is expected.
    pub fn with_msize(msize: u32) -> Self {
        Server {
            msize: (msize as usize).max(IO_HDR_SZ + 256),
            fids: BTreeMap::new(),
            extended: false,
            epoch: 0,
            features: 0,
            supported_features: 0,
            streams: BTreeMap::new(),
            lease_gens: BTreeMap::new(),
            pending_callbacks: BTreeMap::new(),
            callbacks: VecDeque::new(),
            next_cb_tag: CALLBACK_TAG_FIRST,
            export_id: [0xe1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
            logical_session_id: [0xe2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2],
            session_version: 1,
            journal: OperationJournal::new(),
        }
    }

    pub fn msize(&self) -> usize {
        self.msize
    }

    /// Whether the extended dialect was negotiated on this session.
    pub fn is_extended(&self) -> bool {
        self.extended
    }

    /// The server epoch carried by a feature-aware `Rversion`.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// Set the server epoch carried by a feature-aware `Rversion`.
    pub fn set_epoch(&mut self, epoch: u16) {
        self.epoch = epoch;
    }

    /// The feature bits this server advertises; zero in P0.
    pub fn supported_features(&self) -> u32 {
        self.supported_features
    }

    /// Set the advertised feature policy for negotiation tests.
    pub fn set_supported_features(&mut self, supported: u32) {
        self.supported_features = supported;
    }

    /// The feature bits negotiated on this session.
    pub fn negotiated_features(&self) -> u32 {
        self.features
    }

    pub fn export_id(&self) -> [u8; 16] {
        self.export_id
    }

    pub fn logical_session_id(&self) -> [u8; 16] {
        self.logical_session_id
    }

    pub fn set_operation_identity(&mut self, export_id: [u8; 16], logical_session_id: [u8; 16]) -> Result<()> {
        if export_id == [0u8; 16] || logical_session_id == [0u8; 16] {
            return Err("operation identity invalid".into());
        }
        self.export_id = export_id;
        self.logical_session_id = logical_session_id;
        Ok(())
    }

    pub fn operation_journal(&self) -> &OperationJournal {
        &self.journal
    }

    pub fn session_version(&self) -> u64 {
        self.session_version
    }

    /// The current lease generation tracked for `qid_path`, when any.
    pub fn lease_generation(&self, qid_path: u64) -> Option<u64> {
        self.lease_gens.get(&qid_path).copied()
    }

    /// Seed the tracked lease generation for `qid_path` (host/test seam).
    pub fn set_lease_generation(&mut self, qid_path: u64, generation: u64) {
        self.lease_gens.insert(qid_path, generation);
    }

    fn fid_lease_generation(&self, handler: &H, fid: &Fid<H::Aux>) -> Option<u64> {
        if let Some(generation) = handler.lease_generation(fid) {
            return Some(generation);
        }
        if handler.volatility(fid) == VolatilityClass::Leased {
            self.lease_gens.get(&fid.qid.path).copied()
        } else {
            None
        }
    }

    fn check_fence(
        &self,
        handler: &mut H,
        fid: &Fid<H::Aux>,
        fence: LeaseFence,
    ) -> Result<(), String> {
        let current = self.fid_lease_generation(handler, fid);
        handler.validate_fence(fid, fence, current)
    }

    /// Whether negotiated `FEAT_RAS_CALLBACKS` establishes the session-wide
    /// all-kind RAS subscription.
    pub fn ras_subscribed(&self) -> bool {
        self.features & FEAT_RAS_CALLBACKS != 0
    }

    /// The per-open format state of `fid`, if it exists.
    pub fn open_format(&self, fid: u32) -> Option<OpenFormat> {
        self.fids.get(&fid).map(|f| f.format)
    }

    fn negotiate_version(
        &mut self,
        tag: u16,
        asked: u32,
        version: Vec<u8>,
        feature_mask: Option<u32>,
    ) -> Msg {
        let (reply_version, reply_msize) = if version == VERSION_EXTENDED {
            self.extended = true;
            self.msize = asked as usize;
            (VERSION_EXTENDED.to_vec(), asked)
        } else if version.starts_with(b"9P") {
            self.extended = false;
            self.msize = asked as usize;
            (VERSION.to_vec(), asked)
        } else {
            self.extended = false;
            self.msize = 0;
            (b"unknown".to_vec(), 0)
        };
        match feature_mask {
            Some(client_mask) => {
                let negotiated = negotiate_features(client_mask, self.supported_features);
                self.features = negotiated;
                Msg::RversionFeature {
                    tag,
                    msize: reply_msize,
                    version: reply_version,
                    epoch: self.epoch,
                    feature_mask: negotiated,
                }
            }
            None => {
                self.features = 0;
                Msg::Rversion { tag, msize: reply_msize, version: reply_version }
            }
        }
    }

    /// Answer one request.  A reply type handed in as a request is
    /// refused with `Rerror`, never stepped.
    pub fn handle(&mut self, message: Msg, handler: &mut H) -> Msg {
        if !message.kind().is_request() {
            return Msg::Rerror { tag: message.tag(), ename: b"a reply is not a request".to_vec() };
        }
        self.handle_extended(message, handler).0
    }

    /// Answer one request and return the reply's extension TLVs.
    pub fn handle_extended(&mut self, message: Msg, handler: &mut H) -> (Msg, Exts) {
        self.handle_extended_with_handle(message, [0u8; 8], handler)
    }

    /// Answer one request with the extended frame's `FidHandle`.
    pub fn handle_extended_with_handle(
        &mut self,
        message: Msg,
        fid_handle: [u8; 8],
        handler: &mut H,
    ) -> (Msg, Exts) {
        if !message.kind().is_request() {
            return (
                Msg::Rerror { tag: message.tag(), ename: b"a reply is not a request".to_vec() },
                Exts::default(),
            );
        }
        if let Err(reason) = message.validate_tag(self.negotiated_features()) {
            return (
                Msg::Rerror { tag: message.tag(), ename: reason.as_bytes().to_vec() },
                Exts::default(),
            );
        }
        if matches!(message, Msg::Tack { .. } | Msg::Rack { .. }) {
            return (
                Msg::Rerror { tag: message.tag(), ename: b"bad fcall type".to_vec() },
                Exts::default(),
            );
        }
        self.step_ext_handle(handler, message, &Exts::default(), fid_handle)
    }

    /// Drain queued callbacks from the server and handler.  RAS events are
    /// dropped until `FEAT_RAS_CALLBACKS` was negotiated; emitted events are
    /// recorded in the pending table so their ACK correlates by tag and kind.
    pub fn drain_callbacks(&mut self, handler: &mut H) -> Vec<Msg> {
        let mut queued: Vec<Msg> = self.callbacks.drain(..).collect();
        if let Some(queue) = handler.callback_queue() {
            queued.extend(queue.drain());
        }
        let mut out = Vec::with_capacity(queued.len());
        for msg in queued {
            if let Msg::TfaultEvent { tag, event } = &msg {
                if !self.ras_subscribed()
                    || !is_server_callback_tag(*tag)
                    || event.validate().is_err()
                    || event.encode().len() != RAS_EVENT_BODY_LEN
                {
                    continue;
                }
                if !self.pending_callbacks.contains_key(tag) {
                    self.pending_callbacks
                        .insert(*tag, PendingServerCallback::RasEvent { event_seq: event.event_seq });
                }
            }
            out.push(msg);
        }
        out
    }

    /// Queue one `Tfault_event` when `FEAT_RAS_CALLBACKS` was negotiated, under
    /// a fresh callback tag tracked for ACK correlation.  Returns the tag.
    pub fn push_ras_event(&mut self, event: RasEvent) -> Option<u16> {
        if !self.ras_subscribed() || event.validate().is_err() {
            return None;
        }
        let tag = self.next_callback_tag();
        self.pending_callbacks
            .insert(tag, PendingServerCallback::RasEvent { event_seq: event.event_seq });
        self.callbacks.push_back(Msg::TfaultEvent { tag, event });
        Some(tag)
    }

    /// Validate and retire a RAS acknowledgement by callback tag, kind and
    /// echoed sequence.  Lease state is never touched.
    pub fn take_ras_ack(&mut self, tag: u16, ack: &RasAck) -> Result<(), &'static str> {
        if !self.ras_subscribed() {
            return Err("ras callback not negotiated");
        }
        if !is_server_callback_tag(tag) {
            return Err("bad callback tag");
        }
        match self.pending_callbacks.get(&tag).copied() {
            Some(PendingServerCallback::RasEvent { event_seq }) if event_seq == ack.event_seq => {
                self.pending_callbacks.remove(&tag);
                Ok(())
            }
            Some(PendingServerCallback::RasEvent { .. }) => Err("ras ack sequence mismatch"),
            Some(PendingServerCallback::LeaseRevoke) => Err("callback kind mismatch"),
            None => Err("unknown callback tag"),
        }
    }

    /// Clunk every fid still open and tell the handler the conversation
    /// ended.
    pub fn close(&mut self, handler: &mut H) {
        self.reset_session(handler);
        handler.ended();
    }

    /// Abort one negotiated session without ending the connection: a new
    /// `Tversion` resets the dialect, fids, streams and queued callbacks.
    pub fn reset_session(&mut self, handler: &mut H) {
        self.streams.clear();
        for (_, fid) in std::mem::take(&mut self.fids) {
            handler.clunked(fid);
        }
        self.pending_callbacks.clear();
        self.callbacks.clear();
        self.lease_gens.clear();
        self.next_cb_tag = CALLBACK_TAG_FIRST;
        self.extended = false;
        self.features = 0;
        self.journal = OperationJournal::new();
        self.session_version = self.session_version.saturating_add(1).max(1);
    }

    fn next_callback_tag(&mut self) -> u16 {
        let start = self.next_cb_tag;
        let mut tag = start;
        loop {
            if !self.pending_callbacks.contains_key(&tag) {
                self.next_cb_tag = if tag >= CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
                return tag;
            }
            tag = if tag >= CALLBACK_TAG_LAST { CALLBACK_TAG_FIRST } else { tag + 1 };
            if tag == start {
                // Every tag is occupied; reuse the next one (bounded session).
                self.next_cb_tag = start;
                return start;
            }
        }
    }

    fn enqueue_revoke(&mut self, qid_path: u64, target_mode: u8) {
        let lease_gen = {
            let entry = self.lease_gens.entry(qid_path).or_insert(1);
            *entry = entry.wrapping_add(1);
            if *entry == 0 {
                *entry = 2;
            }
            *entry
        };
        let tag = self.next_callback_tag();
        let mut block_ranges = Vec::with_capacity(8);
        block_ranges.extend_from_slice(&0u32.to_le_bytes());
        block_ranges.extend_from_slice(&u32::MAX.to_le_bytes());
        self.pending_callbacks.insert(tag, PendingServerCallback::LeaseRevoke);
        self.callbacks.push_back(Msg::TleaseRevoke {
            tag,
            qid_path,
            lease_gen,
            target_mode,
            num_blocks: 1,
            block_ranges,
        });
    }

    fn volatility_exts(&mut self, handler: &H, fid: &Fid<H::Aux>, granted_mode: u8) -> Exts {
        let class = handler.volatility(fid);
        let lease_gen = lease_gen_value(&mut self.lease_gens, fid.qid.path, class);
        Exts {
            qid_volatility: Some(QidVolatility::new(class, lease_gen, granted_mode)),
            ..Exts::default()
        }
    }

    fn clunk_current(&mut self, handler: &mut H) {
        if let Some(fid) = self.fids.remove(&FID_CURRENT) {
            handler.clunked(fid);
        }
    }

    fn step_ext(&mut self, handler: &mut H, message: Msg, request_exts: &Exts) -> (Msg, Exts) {
        self.step_ext_handle(handler, message, request_exts, [0u8; 8])
    }

    fn operation_class_for_message(&self, message: &Msg) -> Option<OperationClass> {
        match message {
            Msg::Tcompound { op_stream, .. } => {
                let mut ops: Vec<Msg> = Vec::new();
                let mut rest = op_stream.as_slice();
                while !rest.is_empty() {
                    if rest.len() < 7 {
                        return None;
                    }
                    let size = u32::from_le_bytes(rest[..4].try_into().ok()?) as usize;
                    if size < 7 || size > rest.len() {
                        return None;
                    }
                    let Some((msg, took)) = Msg::decode(&rest[..size]) else {
                        return None;
                    };
                    if took != size {
                        return None;
                    }
                    ops.push(msg);
                    rest = &rest[size..];
                }
                Some(classify_compound_ops(&ops))
            }
            Msg::Tclunk { fid, .. } => {
                let can_orclose = match self.fids.get(fid) {
                    Some(fid) if fid.omode >= 0 => (fid.omode as u8) & ORCLOSE != 0,
                    Some(_) => false,
                    None => true,
                };
                Some(classify_message(message, can_orclose))
            }
            _ => Some(classify_message(message, false)),
        }
    }

    fn operation_canonical(
        &self,
        message: &Msg,
        fid_handle: [u8; 8],
        request_exts: &Exts,
    ) -> Option<Vec<u8>> {
        let fid_num = match message {
            Msg::Topen { fid, .. }
            | Msg::Tcreate { fid, .. }
            | Msg::Twrite { fid, .. }
            | Msg::Tremove { fid, .. }
            | Msg::Twstat { fid, .. }
            | Msg::Tclunk { fid, .. } => Some(*fid),
            Msg::Tstream { fid_handle, .. } => {
                u32::try_from(u64::from_le_bytes(*fid_handle)).ok()
            }
            _ => None,
        };
        let qid_path = fid_num
            .and_then(|fid| self.fids.get(&fid).map(|fid| fid.qid.path))
            .unwrap_or(0);
        let handle = if fid_handle != [0u8; 8] {
            fid_handle
        } else {
            let mut h = [0u8; 8];
            h[..4].copy_from_slice(&fid_num.unwrap_or(0).to_le_bytes());
            h
        };
        let format = match request_exts.obinary {
            true => 1,
            false => 0,
        };
        match message {
            Msg::Topen { mode, .. } => Some(canonical_open(
                &self.export_id,
                &self.logical_session_id,
                &handle,
                (0, 0, qid_path),
                *mode,
                format,
            )),
            Msg::Twrite { offset, data, .. } => {
                let mode = fid_num
                    .and_then(|fid| self.fids.get(&fid))
                    .map(|fid| fid.omode as u8)
                    .unwrap_or(0);
                Some(canonical_write(
                    &self.export_id,
                    &self.logical_session_id,
                    &handle,
                    (0, 0, qid_path),
                    mode,
                    format,
                    *offset as u64,
                    data,
                ))
            }
            Msg::Tremove { .. } => Some(canonical_remove(
                &self.export_id,
                &self.logical_session_id,
                &handle,
                (0, 0, qid_path),
            )),
            Msg::Tcompound { op_stream, .. } => Some(canonical_compound(
                &self.export_id,
                &self.logical_session_id,
                op_stream,
                [0u8; 4],
            )),
            _ => {
                let extra = message.encode_body_vec()?;
                Some(canonical_generic(
                    &self.export_id,
                    &self.logical_session_id,
                    &handle,
                    (0, 0, qid_path),
                    &extra,
                ))
            }
        }
    }

    fn replay_userland_reply(semantic: &[u8], tag: u16) -> Option<Msg> {
        let (typ, body) = semantic.split_first()?;
        Msg::decode_body(*typ, tag, body)
    }

    fn step_ext_handle(
        &mut self,
        handler: &mut H,
        message: Msg,
        request_exts: &Exts,
        fid_handle: [u8; 8],
    ) -> (Msg, Exts) {
        let tag = message.tag();
        let refusal = |ename: &str| {
            (Msg::Rerror { tag, ename: ename.as_bytes().to_vec() }, Exts::default())
        };
        let Some(class) = self.operation_class_for_message(&message) else {
            return refusal(ERR_INVALID);
        };
        if request_exts.operation_id.is_some() && self.features & FEAT_OPERATION_ID == 0 {
            return refusal(ERR_UNSUPPORTED);
        }
        if self.features & FEAT_OPERATION_ID != 0 {
            if let Err(ename) =
                validate_operation_record(self.features, class, request_exts.operation_id)
            {
                return refusal(ename);
            }
        }
        let Some(operation_id) = request_exts.operation_id else {
            return self.step_ext_execute(handler, message, request_exts, fid_handle);
        };
        if class != OperationClass::Required {
            return refusal(ERR_INVALID);
        }
        if !handler.operation_idempotent() {
            return refusal(ERR_UNSUPPORTED);
        }
        let opcode = message.kind().number();
        let Some(canonical) = self.operation_canonical(&message, fid_handle, request_exts) else {
            return refusal(ERR_INVALID);
        };
        let fp = fingerprint(opcode, &canonical);
        let key = OperationKey {
            export_id: self.export_id,
            logical_session_id: self.logical_session_id,
            operation_id,
        };
        match self.journal.lookup(key, fp) {
            Ok(LookupOutcome::Completed(semantic)) => {
                if let Some(reply) = Self::replay_userland_reply(&semantic, tag) {
                    return (reply, Exts::default());
                }
                return refusal(ERR_INVALID);
            }
            Ok(LookupOutcome::InFlight) => match handler.reconcile_operation(&key) {
                ReconcileOutcome::NotApplied => {
                    self.journal.remove_unresolved(&key);
                }
                ReconcileOutcome::Applied(reply) => {
                    if let Ok(Some(_)) =
                        self.journal.reconcile_unresolved(&key, &ReconcileOutcome::Applied(reply.clone()))
                        && let Some(msg) = Self::replay_userland_reply(&reply, tag)
                    {
                        return (msg, Exts::default());
                    }
                    return refusal(ERR_INVALID);
                }
                ReconcileOutcome::RetryLater => {
                    self.journal.fence_local(&key);
                    return refusal("operation journal: session fenced");
                }
            },
            Ok(LookupOutcome::None) => {}
            Err(ename) => return refusal(ename),
        }
        let reply_budget = self.msize.max(4096).min(16 * 1024 * 1024);
        match self.journal.begin(key, fp, reply_budget) {
            Ok(BeginOutcome::Execute) => {}
            Ok(BeginOutcome::Completed(semantic)) => {
                if let Some(reply) = Self::replay_userland_reply(&semantic, tag) {
                    return (reply, Exts::default());
                }
                return refusal(ERR_INVALID);
            }
            Ok(BeginOutcome::InFlight) => return refusal("operation id conflict"),
            Err(ename) => return refusal(ename),
        }
        let mut token = [0u8; 16];
        for (i, slot) in token.iter_mut().enumerate() {
            *slot = canonical.get(i % canonical.len().max(1)).copied().unwrap_or(1) ^ (i as u8).wrapping_mul(17);
        }
        if token == [0u8; 16] {
            token[0] = 1;
        }
        if let Err(ename) = handler.begin_operation(&key, token, &canonical) {
            self.journal.remove_unresolved(&key);
            return refusal(&ename);
        }
        let (reply, reply_exts) = self.step_ext_execute(handler, message, request_exts, fid_handle);
        if matches!(reply, Msg::Rerror { .. }) {
            self.journal.remove_unresolved(&key);
            return (reply, reply_exts);
        }
        let Some(body) = reply.encode_body_vec() else {
            self.journal.remove_unresolved(&key);
            return refusal(ERR_INVALID);
        };
        if let Err(ename) = handler.finish_operation(&key, reply.kind().number(), &body) {
            self.journal.fence_local(&key);
            return refusal(&ename);
        }
        let mut semantic = Vec::with_capacity(1 + body.len());
        semantic.push(reply.kind().number());
        semantic.extend_from_slice(&body);
        if self.journal.complete(&key, &semantic).is_err() {
            self.journal.fence_local(&key);
            return refusal("operation journal: session fenced");
        }
        (reply, reply_exts)
    }

    fn step_ext_execute(
        &mut self,
        handler: &mut H,
        message: Msg,
        request_exts: &Exts,
        fid_handle: [u8; 8],
    ) -> (Msg, Exts) {
        let tag = message.tag();
        let refusal = |ename: &str| (Msg::Rerror { tag, ename: ename.as_bytes().to_vec() }, Exts::default());
        if !self.extended
            && matches!(
                message,
                Msg::Tcompound { .. }
                    | Msg::Tstream { .. }
                    | Msg::TleaseRevoke { .. }
                    | Msg::TfaultEvent { .. }
                    | Msg::RfaultAck { .. }
                    | Msg::Tack { .. }
                    | Msg::Rack { .. }
            )
        {
            return refusal("bad fcall type");
        }
        if matches!(message, Msg::Tsync { .. })
            && self.features & FEAT_BURST_FENCED_WRITES == 0
        {
            return refusal("tsync/rsync requires FEAT_BURST_FENCED_WRITES");
        }
        if request_exts.lease_fence.is_some()
            && self.features & FEAT_BURST_FENCED_WRITES == 0
        {
            return refusal("EXT_LEASE_FENCE requires FEAT_BURST_FENCED_WRITES");
        }
        let revoke = match &message {
            Msg::Twrite { fid, .. }
            | Msg::Twstat { fid, .. }
            | Msg::Tremove { fid, .. }
            | Msg::Tcreate { fid, .. } => self.fids.get(fid).and_then(|f| {
                (handler.volatility(f) == VolatilityClass::Leased).then_some((f.qid.path, 2u8))
            }),
            Msg::Topen { fid, mode, .. } if mode & OTRUNC != 0 => self.fids.get(fid).and_then(|f| {
                (handler.volatility(f) == VolatilityClass::Leased).then_some((f.qid.path, 2u8))
            }),
            _ => None,
        };
        let mut reply_exts = Exts::default();
        if request_exts.obinary {
            reply_exts.obinary = true;
        }
        let reply = match message {
            Msg::Tversion { msize: asked, version, .. } => {
                self.negotiate_version(tag, asked, version, None)
            }
            Msg::TversionFeature { msize: asked, version, feature_mask, .. } => {
                self.negotiate_version(tag, asked, version, Some(feature_mask))
            }
            Msg::Tauth { afid, uname, aname, .. } => {
                if self.fids.contains_key(&afid) {
                    return refusal("duplicate fid");
                }
                let mut fid = Fid::new(afid);
                match handler.auth(&mut fid, &uname, &aname) {
                    Ok(aqid) => {
                        self.fids.insert(afid, fid);
                        Msg::Rauth { tag, aqid }
                    }
                    Err(words) => {
                        handler.clunked(fid);
                        return refusal(&words);
                    }
                }
            }
            Msg::Tattach { fid: number, afid, uname, aname, .. } => {
                if self.fids.contains_key(&number) {
                    return refusal("duplicate fid");
                }
                let mut fid = Fid::new(number);
                fid.uid = uname.clone();
                if afid != NOFID && afid != number && !self.fids.contains_key(&afid) {
                    handler.clunked(fid);
                    return refusal("unknown fid");
                }
                match handler.attach(&mut fid, &uname, &aname) {
                    Ok(qid) => {
                        fid.qid = qid;
                        let exts = self.volatility_exts(handler, &fid, 0);
                        stream_mark_exts(self.msize, handler, &fid, &mut reply_exts);
                        self.fids.insert(number, fid);
                        reply_exts.qid_volatility = exts.qid_volatility;
                        Msg::Rattach { tag, qid }
                    }
                    Err(words) => {
                        handler.clunked(fid);
                        return refusal(&words);
                    }
                }
            }
            Msg::Tflush { .. } => Msg::Rflush { tag },
            Msg::Twalk { fid: from, newfid: to, wname, .. } => {
                let Some(old) = self.fids.get(&from) else {
                    return refusal("unknown fid");
                };
                let (old_qid, old_omode) = (old.qid, old.omode);
                if old_omode != -1 {
                    return refusal("cannot clone open fid");
                }
                if !wname.is_empty() && !old_qid.is_dir() {
                    return refusal("walk in non-directory");
                }
                let mut new = if from == to {
                    self.fids.remove(&from).unwrap_or_else(|| Fid::new(to))
                } else {
                    if self.fids.contains_key(&to) {
                        return refusal("duplicate fid");
                    }
                    let old = self.fids.get(&from).unwrap();
                    let mut new = Fid::new(to);
                    new.qid = old.qid;
                    new.uid = old.uid.clone();
                    if let Err(words) = handler.clone(old, &mut new) {
                        handler.clunked(new);
                        return refusal(&words);
                    }
                    new
                };
                let mut wqid = Vec::with_capacity(wname.len());
                let mut failure = None;
                if from == to && wname.len() > 1 {
                    failure = Some("lib9p: unused documented feature not implemented".to_string());
                } else {
                    for name in &wname {
                        match handler.walk1(&mut new, name) {
                            Ok(qid) => new.qid = qid,
                            Err(words) => {
                                failure = Some(words);
                                break;
                            }
                        }
                        wqid.push(new.qid);
                    }
                }
                let walked = wqid.len();
                match (failure, walked) {
                    (None, _) => {
                        new.qid = if wqid.is_empty() { old_qid } else { wqid[walked - 1] };
                        let exts = self.volatility_exts(handler, &new, 0);
                        stream_mark_exts(self.msize, handler, &new, &mut reply_exts);
                        self.fids.insert(to, new);
                        reply_exts.qid_volatility = exts.qid_volatility;
                        Msg::Rwalk { tag, wqid }
                    }
                    (Some(_), n) if n > 0 => {
                        if from == to {
                            self.fids.insert(to, new);
                        } else {
                            handler.clunked(new);
                        }
                        Msg::Rwalk { tag, wqid }
                    }
                    (Some(words), _) => {
                        if from == to {
                            self.fids.insert(to, new);
                        } else {
                            handler.clunked(new);
                        }
                        return refusal(&words);
                    }
                }
            }
            Msg::Topen { fid: number, mode, .. } => {
                let Some(fid) = self.fids.get_mut(&number) else {
                    return refusal("unknown fid");
                };
                if fid.omode != -1 {
                    return refusal("9P protocol botch");
                }
                if fid.qid.is_dir() && mode & !ORCLOSE != OREAD {
                    return refusal("is a directory");
                }
                let access = match mode & 3 {
                    OREAD => AREAD,
                    OWRITE => AWRITE,
                    ORDWR => AREAD | AWRITE,
                    _ => AEXEC,
                } | if mode & OTRUNC != 0 { AWRITE } else { 0 };
                if fid.qid.is_dir() && access != AREAD {
                    return refusal("permission denied");
                }
                let old_format = fid.format;
                fid.format = if request_exts.obinary { OpenFormat::Binary } else { OpenFormat::Ascii };
                match handler.open(fid, mode) {
                    Ok((qid, iounit)) => {
                        fid.omode = mode as i8;
                        fid.qid = qid;
                        if qid.is_dir() {
                            fid.diroffset = 0;
                        }
                        let granted = match mode & 3 {
                            OREAD => 1,
                            OWRITE | ORDWR => 2,
                            _ => 0,
                        };
                        let class = handler.volatility(fid);
                        let lease_path = fid.qid.path;
                        reply_exts.obinary = fid.format == OpenFormat::Binary;
                        stream_mark_exts(self.msize, handler, fid, &mut reply_exts);
                        let lease_gen = lease_gen_value(&mut self.lease_gens, lease_path, class);
                        reply_exts.qid_volatility = Some(QidVolatility::new(class, lease_gen, granted));
                        Msg::Ropen { tag, qid, iounit }
                    }
                    Err(words) => {
                        fid.format = old_format;
                        return refusal(&words);
                    }
                }
            }
            Msg::Tcreate { fid: number, name, perm, mode, .. } => {
                let Some(fid) = self.fids.get_mut(&number) else {
                    return refusal("unknown fid");
                };
                if fid.omode != -1 {
                    return refusal("9P protocol botch");
                }
                if !fid.qid.is_dir() {
                    return refusal("create in non-directory");
                }
                let old_format = fid.format;
                fid.format = if request_exts.obinary { OpenFormat::Binary } else { OpenFormat::Ascii };
                match handler.create(fid, &name, perm, mode) {
                    Ok((qid, iounit)) => {
                        fid.omode = mode as i8;
                        fid.qid = qid;
                        if qid.is_dir() {
                            fid.diroffset = 0;
                        }
                        let granted = match mode & 3 {
                            OREAD => 1,
                            OWRITE | ORDWR => 2,
                            _ => 0,
                        };
                        let class = handler.volatility(fid);
                        let lease_path = fid.qid.path;
                        reply_exts.obinary = fid.format == OpenFormat::Binary;
                        stream_mark_exts(self.msize, handler, fid, &mut reply_exts);
                        let lease_gen = lease_gen_value(&mut self.lease_gens, lease_path, class);
                        reply_exts.qid_volatility = Some(QidVolatility::new(class, lease_gen, granted));
                        Msg::Rcreate { tag, qid, iounit }
                    }
                    Err(words) => {
                        fid.format = old_format;
                        return refusal(&words);
                    }
                }
            }
            Msg::Tread { fid: number, offset, count, .. } => {
                let Some(fid) = self.fids.get_mut(&number) else {
                    return refusal("unknown fid");
                };
                if handler.volatility(fid) == VolatilityClass::Volatile {
                    reply_exts.qid_volatility =
                        Some(QidVolatility::new(VolatilityClass::Volatile, 0, 0));
                }
                if i32::try_from(count).is_err() {
                    return refusal("9P protocol botch");
                }
                if offset < 0 || (fid.qid.is_dir() && offset != 0 && offset != fid.diroffset) {
                    return refusal("bad offset");
                }
                let hdr = if self.extended { EXT_IO_HDR_SZ } else { IO_HDR_SZ };
                let room = match self.msize.checked_sub(hdr) {
                    Some(room) => (count as usize).min(room),
                    None => (count as usize).min(self.msize.saturating_sub(
                        if self.extended { EXT_HEADER_LEN + 4 } else { HEADER_LEN + 4 },
                    )),
                };
                if !matches!(fid.access(), OREAD | ORDWR | OEXEC) {
                    return refusal("9P protocol botch");
                }
                let mut buf = vec![0u8; room];
                match handler.read(fid, offset, &mut buf) {
                    Ok(n) if n <= room => {
                        let is_dir = fid.qid.is_dir();
                        if is_dir {
                            fid.diroffset = offset.saturating_add(n as i64);
                        }
                        buf.truncate(n);
                        Msg::Rread { tag, data: buf }
                    }
                    Ok(_) => return refusal("read answered more than its buffer holds"),
                    Err(words) => return refusal(&words),
                }
            }
            Msg::Twrite { fid: number, offset, data, .. } => {
                if let Some(fence) = request_exts.lease_fence {
                    let Some(fid) = self.fids.get(&number) else {
                        return refusal("unknown fid");
                    };
                    if let Err(words) = self.check_fence(handler, fid, fence) {
                        return (Msg::Rerror { tag, ename: words.into_bytes() }, Exts::default());
                    }
                }
                let Some(fid) = self.fids.get_mut(&number) else {
                    return refusal("unknown fid");
                };
                if i32::try_from(data.len()).is_err() || offset < 0 {
                    return refusal("9P protocol botch");
                }
                let hdr = if self.extended { EXT_IO_HDR_SZ } else { IO_HDR_SZ };
                let room = data.len().min(self.msize.saturating_sub(hdr));
                if !matches!(fid.access(), OWRITE | ORDWR) {
                    let words = format!("write on fid with open mode 0x{}x", fid.omode as i32 as u32);
                    return (Msg::Rerror { tag, ename: words.into_bytes() }, Exts::default());
                }
                match handler.write(fid, offset, &data[..room]) {
                    Ok(count) => Msg::Rwrite { tag, count },
                    Err(words) => return refusal(&words),
                }
            }
            Msg::Tclunk { fid: number, .. } => match self.fids.remove(&number) {
                Some(fid) => {
                    handler.clunked(fid);
                    Msg::Rclunk { tag }
                }
                None => return refusal("unknown fid"),
            },
            Msg::Tremove { fid: number, .. } => match self.fids.remove(&number) {
                None => return refusal("unknown fid"),
                Some(mut fid) => {
                    let reply = match handler.remove(&mut fid) {
                        Ok(()) => Msg::Rremove { tag },
                        Err(words) => Msg::Rerror { tag, ename: words.into_bytes() },
                    };
                    handler.clunked(fid);
                    if matches!(reply, Msg::Rerror { .. }) {
                        return (reply, Exts::default());
                    }
                    reply
                }
            },
            Msg::Tstat { fid: number, .. } => {
                let Some(fid) = self.fids.get(&number) else {
                    return refusal("unknown fid");
                };
                match handler.stat(fid) {
                    Ok(stat) => match stat.to_vec() {
                        Some(bytes) => Msg::Rstat { tag, stat: bytes },
                        None => return refusal("convD2M fails"),
                    },
                    Err(words) => return refusal(&words),
                }
            }
            Msg::Twstat { fid: number, stat, .. } => {
                let Some(fid) = self.fids.get_mut(&number) else {
                    return refusal("unknown fid");
                };
                if !H::has_wstat(handler) {
                    return refusal("wstat prohibited");
                }
                let record = if stat.is_empty() {
                    Stat::default()
                } else {
                    let Some((record, took)) = Stat::decode(&stat) else {
                        return refusal("bad directory in wstat");
                    };
                    if took != stat.len() {
                        return refusal("bad directory in wstat");
                    }
                    record
                };
                if record.r#type != 0xffff {
                    return refusal("wstat -- attempt to change type");
                }
                if record.dev != 0xffff_ffff {
                    return refusal("wstat -- attempt to change dev");
                }
                if record.qid.r#type != 0xff
                    || record.qid.vers != 0xffff_ffff
                    || record.qid.path != u64::MAX
                {
                    return refusal("wstat -- attempt to change qid");
                }
                if record.muid.first().is_some_and(|&b| b != 0) {
                    return refusal("wstat -- attempt to change muid");
                }
                if record.mode != 0xffff_ffff
                    && (record.mode & DMDIR) >> 24 != u32::from(fid.qid.r#type & Qid::QTDIR)
                {
                    return refusal("wstat -- attempt to change DMDIR bit");
                }
                match handler.wstat(fid, &record) {
                    Ok(()) => Msg::Rwstat { tag },
                    Err(words) => return refusal(&words),
                }
            }
            Msg::Tcompound { num_ops, op_stream, .. } => {
                let (num_completed, status, result_stream, compound_exts) =
                    self.handle_compound(num_ops, &op_stream, handler, request_exts);
                if compound_exts.obinary {
                    reply_exts.obinary = true;
                }
                if compound_exts.qid_volatility.is_some() {
                    reply_exts.qid_volatility = compound_exts.qid_volatility;
                }
                Msg::Rcompound { tag, num_completed, status, result_stream }
            }
            Msg::Tstream { .. } => {
                let (reply, exts) = self.handle_stream(message, request_exts, handler);
                if !matches!(reply, Msg::Rerror { .. }) {
                    let _ = revoke;
                }
                return (reply, exts);
            }
            Msg::Tsync { lease_generation, .. } => {
                let Ok(fid_number) = u32::try_from(u64::from_le_bytes(fid_handle)) else {
                    return refusal("bad fid handle");
                };
                let Some(fid) = self.fids.get(&fid_number) else {
                    return refusal("unknown fid");
                };
                let current = self.fid_lease_generation(handler, fid);
                if let Err(words) =
                    handler.validate_sync_generation(fid, lease_generation, current)
                {
                    return refusal(&words);
                }
                let Some(fid) = self.fids.get_mut(&fid_number) else {
                    return refusal("unknown fid");
                };
                match handler.sync(fid, lease_generation) {
                    Ok(()) => Msg::Rsync { tag },
                    Err(words) => return refusal(&words),
                }
            }
            Msg::TleaseRevoke { .. }
            | Msg::RleaseAck { .. }
            | Msg::TfaultEvent { .. }
            | Msg::RfaultAck { .. }
            | Msg::Tack { .. }
            | Msg::Rack { .. }
            | Msg::Rsync { .. } => return refusal("bad fcall type"),
            _ => unreachable!("a reply is not a request"),
        };
        if !matches!(reply, Msg::Rerror { .. })
            && let Some((path, mode)) = revoke
        {
            self.enqueue_revoke(path, mode);
        }
        (reply, reply_exts)
    }

    fn handle_compound(
        &mut self,
        num_ops: u16,
        op_stream: &[u8],
        handler: &mut H,
        request_exts: &Exts,
    ) -> (u16, u16, Vec<u8>, Exts) {
        if num_ops as usize > MAX_COMPOUND_OPS {
            return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
        }
        let mut ops = Vec::new();
        let mut rest = op_stream;
        while !rest.is_empty() {
            if rest.len() < 7 {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            }
            let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            if size < 7 || size > rest.len() {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            }
            let Some((message, took)) = Msg::decode(&rest[..size]) else {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            };
            if took != size || !message.kind().is_request() {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            }
            ops.push(message);
            rest = &rest[size..];
        }
        if ops.len() != num_ops as usize {
            return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
        }
        let mut seen_mutator = false;
        let mut trailing = false;
        for message in &ops {
            let is_prefix = matches!(message, Msg::Twalk { .. } | Msg::Tstat { .. });
            let is_mutator = matches!(
                message,
                Msg::Topen { .. }
                    | Msg::Tcreate { .. }
                    | Msg::Twrite { .. }
                    | Msg::Tremove { .. }
                    | Msg::Twstat { .. }
            );
            let is_trailing = matches!(
                message,
                Msg::Tread { fid, .. } | Msg::Tclunk { fid, .. } if *fid == FID_CURRENT
            );
            if !is_prefix && !is_mutator && !is_trailing {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            }
            if is_trailing {
                trailing = true;
                continue;
            }
            if trailing {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            }
            if is_mutator {
                if seen_mutator {
                    return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
                }
                seen_mutator = true;
            } else if seen_mutator {
                return (0, COMPOUND_EINVAL, Vec::new(), Exts::default());
            }
        }
        if let Some(fid) = self.fids.remove(&FID_CURRENT) {
            handler.clunked(fid);
        }
        let mut results = Vec::new();
        let mut completed = 0u16;
        let mut compound_exts = Exts { obinary: request_exts.obinary, ..Exts::default() };
        let inner_exts = Exts { obinary: request_exts.obinary, ..Exts::default() };
        for message in ops {
            let (reply, reply_exts) =
                self.step_ext_execute(handler, message, &inner_exts, [0u8; 8]);
            if reply_exts.qid_volatility.is_some() {
                compound_exts.qid_volatility = reply_exts.qid_volatility;
            }
            if matches!(reply, Msg::Rerror { .. }) {
                let status = match &reply {
                    Msg::Rerror { ename, .. } => match ename.as_slice() {
                        b"file does not exist"
                        | b"file not found"
                        | b"unknown fid"
                        | b"no such file"
                        | b"bad fid" => COMPOUND_ENOENT,
                        _ => COMPOUND_EIO,
                    },
                    _ => COMPOUND_EIO,
                };
                self.clunk_current(handler);
                return (completed, status, results, compound_exts);
            }
            let Some(frame) = reply.to_vec() else {
                self.clunk_current(handler);
                return (completed, COMPOUND_EIO, results, compound_exts);
            };
            results.extend_from_slice(&frame);
            completed += 1;
        }
        (completed, COMPOUND_OK, results, compound_exts)
    }

    fn handle_stream(
        &mut self,
        message: Msg,
        request_exts: &Exts,
        handler: &mut H,
    ) -> (Msg, Exts) {
        let Msg::Tstream { tag, fid_handle, stream_id, flags, offset, count, data, .. } = message
        else {
            return (
                Msg::Rerror { tag: 0, ename: b"not a Tstream".to_vec() },
                Exts::default(),
            );
        };
        let refusal = |ename: &str| {
            (Msg::Rerror { tag, ename: ename.as_bytes().to_vec() }, Exts::default())
        };
        let handle = u64::from_le_bytes(fid_handle);
        let Ok(fid_num) = u32::try_from(handle) else {
            return refusal("bad stream handle");
        };
        if let Some(fence) = request_exts.lease_fence {
            let Some(fid) = self.fids.get(&fid_num) else {
                return refusal("unknown fid");
            };
            if let Err(words) = self.check_fence(handler, fid, fence) {
                return refusal(&words);
            }
        }
        let open = flags & (STREAM_OPEN_READ | STREAM_OPEN_WRITE);
        let batch = self
            .msize
            .saturating_sub(EXT_IO_HDR_SZ + 16)
            .min(BULK_BATCH_BYTES)
            .max(1) as u32;
        if open != 0 && flags & (STREAM_DATA | STREAM_CREDIT) == 0 {
            let Some(fid) = self.fids.get_mut(&fid_num) else {
                return refusal("unknown fid");
            };
            let class = handler.volatility(fid);
            let qid_path = fid.qid.path;
            let credit = match handler.stream_open(fid, stream_id, flags, offset) {
                Ok(0) => self.msize.saturating_sub(EXT_IO_HDR_SZ + 16).min(STREAM_DEFAULT_CREDIT as usize).max(1) as u32,
                Ok(credit) => credit.min(0x3fff_ffff),
                Err(words) => return refusal(&words),
            };
            self.streams.insert(
                stream_id,
                StreamRuntime {
                    fid: fid_num,
                    qid_path,
                    readable: flags & STREAM_OPEN_READ != 0,
                    writable: flags & STREAM_OPEN_WRITE != 0,
                    ceiling: credit,
                    credit,
                    committed: offset,
                },
            );
            let exts = Exts {
                stream_prio: Some((STREAM_TIER_BULK << 30) | credit),
                qid_volatility: (class == VolatilityClass::Volatile).then(|| {
                    QidVolatility::new(VolatilityClass::Volatile, 0, 0)
                }),
                ..Exts::default()
            };
            return (Msg::Rstream { tag, stream_id, chunk_seq: offset, data: Vec::new() }, exts);
        }
        let Some(mut runtime) = self.streams.get(&stream_id).copied() else {
            return refusal("stream is not open");
        };
        let Some(fid) = self.fids.get_mut(&fid_num) else {
            return refusal("unknown fid");
        };
        if runtime.fid != fid_num || runtime.qid_path != fid.qid.path {
            return refusal("stream file mismatch");
        }
        let class = handler.volatility(fid);
        let exts_for = |credit: u32| Exts {
            stream_prio: Some((STREAM_TIER_BULK << 30) | credit),
            qid_volatility: (class == VolatilityClass::Volatile).then(|| {
                QidVolatility::new(VolatilityClass::Volatile, 0, 0)
            }),
            ..Exts::default()
        };
        if flags & STREAM_CREDIT != 0 {
            let new_credit = match handler.stream_credit(fid, stream_id, count) {
                Ok(0) if count == 0 => runtime.ceiling,
                Ok(0) => runtime.ceiling,
                Ok(credit) => credit.min(0x3fff_ffff),
                Err(words) => return refusal(&words),
            };
            runtime.credit = new_credit;
            self.streams.insert(stream_id, runtime);
            return (
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: runtime.committed,
                    data: Vec::new(),
                },
                exts_for(new_credit),
            );
        }
        if flags & STREAM_FIN != 0 {
            if let Err(words) = handler.stream_fin(fid, stream_id) {
                return refusal(&words);
            }
            self.streams.remove(&stream_id);
            return (
                Msg::Rstream {
                    tag,
                    stream_id,
                    chunk_seq: runtime.committed,
                    data: Vec::new(),
                },
                exts_for(0),
            );
        }
        if flags & STREAM_DATA == 0 {
            return refusal("stream flag has no data");
        }
        if count > runtime.credit {
            return refusal("stream credit exceeded");
        }
        if offset.checked_add(count as u64).is_none() {
            return refusal("stream offset overflow");
        }
        let (reply_data, accepted) = if !data.is_empty() {
            if !runtime.writable {
                return refusal("stream is not open for writing");
            }
            if offset != runtime.committed {
                return refusal("stream write cursor mismatch");
            }
            if data.len() != count as usize {
                return refusal("stream write count does not match the payload");
            }
            let written = match handler.stream_write(
                fid,
                stream_id,
                offset,
                &data,
                request_exts.deadline,
            ) {
                Ok(written) => written,
                Err(words) => return refusal(&words),
            };
            if written > count {
                return refusal("stream write exceeds requested count");
            }
            runtime.committed += written as u64;
            (Vec::new(), written)
        } else {
            if !runtime.readable {
                return refusal("stream is not open for reading");
            }
            let want = count.min(batch);
            let read = match handler.stream_read(
                fid,
                stream_id,
                offset,
                want,
                request_exts.deadline,
            ) {
                Ok(data) => data,
                Err(words) => return refusal(&words),
            };
            if read.len() > want as usize {
                return refusal("stream read exceeds requested count");
            }
            let read_len = read.len() as u32;
            if !runtime.writable && read_len != 0 {
                runtime.committed = offset + read_len as u64;
            }
            (read, read_len)
        };
        runtime.credit -= accepted;
        if accepted != 0 && runtime.credit == 0 {
            if let Ok(credit) = handler.stream_credit(fid, stream_id, 0)
                && credit != 0
            {
                runtime.credit = credit.min(runtime.ceiling).min(0x3fff_ffff);
            }
        }
        let credit = runtime.credit;
        let committed = runtime.committed;
        self.streams.insert(stream_id, runtime);
        (
            Msg::Rstream { tag, stream_id, chunk_seq: committed, data: reply_data },
            exts_for(credit),
        )
    }
}

/// Client-side RAS callback state: session-wide subscription, source
/// validation and `(epoch, source_node_id, event_seq)` deduplication.  The
/// state never touches lease state; duplicates are ACKed without enqueueing.
#[allow(dead_code)]
pub struct RasCallbackState {
    subscribed: bool,
    epoch: u16,
    expected_source: Option<[u8; 16]>,
    seen: BTreeSet<(u16, [u8; 16], u64)>,
    high_water: BTreeMap<[u8; 16], u64>,
    queue: VecDeque<RasEvent>,
}

#[allow(dead_code)]
impl RasCallbackState {
    /// Track a session subscription and its negotiated version epoch.
    pub fn new(subscribed: bool, epoch: u16) -> RasCallbackState {
        RasCallbackState {
            subscribed,
            epoch,
            expected_source: None,
            seen: BTreeSet::new(),
            high_water: BTreeMap::new(),
            queue: VecDeque::new(),
        }
    }

    /// Bind the authenticated peer node id events must carry.
    pub fn set_expected_source(&mut self, source: Option<[u8; 16]>) {
        self.expected_source = source;
    }

    /// The subscription epoch.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// Whether the session negotiated `FEAT_RAS_CALLBACKS`.
    pub fn is_subscribed(&self) -> bool {
        self.subscribed
    }

    /// Number of unique events waiting for a reader.
    pub fn queued_len(&self) -> usize {
        self.queue.len()
    }

    /// Drain the accepted events in arrival order.
    pub fn drain_queued(&mut self) -> Vec<RasEvent> {
        self.queue.drain(..).collect()
    }

    /// Receive one `Tfault_event` and produce the correlated `Rfault_ack`.
    /// Malformed/unsubscribed/wrong-source events are `Invalid`, exact
    /// duplicates are `Accepted` without re-enqueueing, and older unseen
    /// sequences are `Stale`.
    pub fn receive_event(&mut self, tag: u16, event: RasEvent) -> RasAck {
        let invalid = || RasAck { event_seq: event.event_seq, status: RasAckStatus::Invalid };
        if !self.subscribed || !is_server_callback_tag(tag) || event.validate().is_err() {
            return invalid();
        }
        if let Some(expected) = self.expected_source {
            if expected != event.source_node_id {
                return invalid();
            }
        }
        let key = (self.epoch, event.source_node_id, event.event_seq);
        if self.seen.contains(&key) {
            return RasAck { event_seq: event.event_seq, status: RasAckStatus::Accepted };
        }
        if let Some(&high) = self.high_water.get(&event.source_node_id) {
            if event.event_seq < high {
                return RasAck { event_seq: event.event_seq, status: RasAckStatus::Stale };
            }
        }
        self.seen.insert(key);
        self.high_water.insert(event.source_node_id, event.event_seq);
        self.queue.push_back(event);
        RasAck { event_seq: event.event_seq, status: RasAckStatus::Accepted }
    }
}

/// `srv()`: answer the conversation on `conn` until end of file.
pub fn serve<S, H>(conn: &mut S, handler: &mut H) -> io::Result<()>
where
    S: Read + Write,
    H: Handler,
{
    serve_with_features(conn, handler, 0)
}

/// `serve` with an explicit advertised feature policy (host/test seam).
pub fn serve_with_msize<S, H>(
    conn: &mut S,
    handler: &mut H,
    msize: u32,
) -> io::Result<()>
where
    S: Read + Write,
    H: Handler,
{
    serve_with_options(conn, handler, msize, 0)
}

pub fn serve_with_features<S, H>(
    conn: &mut S,
    handler: &mut H,
    supported_features: u32,
) -> io::Result<()>
where
    S: Read + Write,
    H: Handler,
{
    serve_with_options(conn, handler, 16 * 1024 + IO_HDR_SZ as u32, supported_features)
}

fn serve_with_options<S, H>(
    conn: &mut S,
    handler: &mut H,
    msize: u32,
    supported_features: u32,
) -> io::Result<()>
where
    S: Read + Write,
    H: Handler,
{
    let mut server: Server<H> = Server::with_msize(msize);
    server.set_supported_features(supported_features);
    let mut extended = false;
    let outcome = 'serve: loop {
        let bytes = match read_message(conn, server.msize()) {
            Err(e) => break Err(e),
            Ok(None) => break Ok(()),
            Ok(Some(bytes)) => bytes,
        };
        // A fresh mount over the same connection starts with a classic
        // Tversion even after the previous session negotiated the extended
        // dialect.  Treat it as a session restart, not a malformed frame.
        let classic_tversion = extended
            && Msg::decode(&bytes).is_some_and(|(message, took)| {
                took == bytes.len()
                    && matches!(
                        message,
                        Msg::Tversion { .. } | Msg::TversionFeature { .. }
                    )
            });
        if classic_tversion {
            server.reset_session(handler);
            extended = false;
        }
        let (message, frame, request_exts) = if extended {
            let Some((message, frame)) = decode_ext_msg(&bytes) else {
                break Err(io::Error::new(io::ErrorKind::InvalidData, "a message that is not one"));
            };
            if frame.flags & HAS_PAYLOAD == 0 && !frame.body.is_empty() {
                break Err(io::Error::new(io::ErrorKind::InvalidData, "a message that is not one"));
            }
            let exts = frame.exts.clone();
            (message, Some(frame), exts)
        } else {
            let Some((message, _)) = Msg::decode(&bytes) else {
                break Err(io::Error::new(io::ErrorKind::InvalidData, "a message that is not one"));
            };
            if !message.kind().is_request() {
                break Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("a reply's type as a request: {}", message.kind()),
                ));
            }
            (message, None, Exts::default())
        };
        if let Err(reason) = message.validate_tag(server.negotiated_features()) {
            break Err(io::Error::new(io::ErrorKind::InvalidData, reason));
        }
        if let Some(frame) = &frame
            && frame.exts.sack_nack.is_some()
            && server.negotiated_features() & FEAT_SACK_NACK == 0
        {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EXT_SACK_NACK was not negotiated",
            ));
        }
        if let Some(frame) = &frame
            && frame.exts.lease_fence.is_some()
            && server.negotiated_features() & FEAT_BURST_FENCED_WRITES == 0
        {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EXT_LEASE_FENCE was not negotiated",
            ));
        }
        if matches!(&message, Msg::Tack { .. } | Msg::Rack { .. }) {
            if let Some(frame) = &frame
                && (frame.fid_handle != [0u8; 8]
                    || frame.flags & HAS_PAYLOAD != 0
                    || !frame.body.is_empty()
                    || frame.exts.sack_nack.is_none())
            {
                break Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "bad transport ack frame",
                ));
            }
            continue;
        }
        if extended
            && let Msg::RleaseAck { tag, qid_path, lease_gen, client_status, .. } = message
        {
            if let Err(reason) = validate_lease_ack_status(client_status) {
                break 'serve Err(io::Error::new(io::ErrorKind::InvalidData, reason));
            }
            if matches!(
                server.pending_callbacks.get(&tag),
                Some(PendingServerCallback::RasEvent { .. })
            ) {
                break 'serve Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "callback kind mismatch",
                ));
            }
            if matches!(
                server.pending_callbacks.get(&tag),
                Some(PendingServerCallback::LeaseRevoke)
            ) {
                server.pending_callbacks.remove(&tag);
            }
            handler.lease_acked(qid_path, lease_gen, client_status);
            let callbacks = server.drain_callbacks(handler);
            for callback in callbacks {
                let Some(bytes) = encode_ext_msg(&callback, &Exts::default()) else {
                    break 'serve Err(io::Error::other("a reply the wire cannot say"));
                };
                if let Err(e) = write_message(conn, &bytes) {
                    break 'serve Err(e);
                }
            }
            continue;
        }
        if let Msg::RfaultAck { tag, ack } = message {
            if !extended || !server.ras_subscribed() {
                break 'serve Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ras callback not negotiated",
                ));
            }
            if let Err(reason) = server.take_ras_ack(tag, &ack) {
                break 'serve Err(io::Error::new(io::ErrorKind::InvalidData, reason));
            }
            handler.ras_acked(tag, ack.event_seq, ack.status.as_u8());
            let callbacks = server.drain_callbacks(handler);
            for callback in callbacks {
                let Some(bytes) = encode_ext_msg(&callback, &Exts::default()) else {
                    break 'serve Err(io::Error::other("a reply the wire cannot say"));
                };
                if bytes.len() > server.msize() {
                    break 'serve Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "a reply the negotiated msize cannot carry",
                    ));
                }
                if let Err(e) = write_message(conn, &bytes) {
                    break 'serve Err(e);
                }
            }
            continue;
        }
        if !message.kind().is_request() {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("a reply's type as a request: {}", message.kind()),
            ));
        }
        let was_extended = server.is_extended();
        let fid_handle = frame.as_ref().map(|frame| frame.fid_handle).unwrap_or([0u8; 8]);
        let (reply, reply_exts) =
            server.step_ext_handle(handler, message, &request_exts, fid_handle);
        let now_extended = server.is_extended();
        if reply_exts.sack_nack.is_some()
            && server.negotiated_features() & FEAT_SACK_NACK == 0
        {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "EXT_SACK_NACK was not negotiated",
            ));
        }
        let reply_bytes = if now_extended
            && !was_extended
            && matches!(
                reply,
                Msg::Rversion { .. } | Msg::RversionEpoch { .. } | Msg::RversionFeature { .. }
            )
        {
            reply.to_vec()
        } else if now_extended {
            encode_ext_msg(&reply, &reply_exts)
        } else {
            reply.to_vec()
        };
        let Some(bytes) = reply_bytes else {
            break Err(io::Error::new(io::ErrorKind::InvalidData, "a reply the wire cannot say"));
        };
        if bytes.len() > server.msize() {
            break Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a reply the negotiated msize cannot carry",
            ));
        }
        if let Err(e) = write_message(conn, &bytes) {
            break Err(e);
        }
        extended = now_extended;
        let callbacks = server.drain_callbacks(handler);
        if extended {
            for callback in callbacks {
                let Some(bytes) = encode_ext_msg(&callback, &Exts::default()) else {
                    break 'serve Err(io::Error::other("a reply the wire cannot say"));
                };
                if bytes.len() > server.msize() {
                    break 'serve Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "a reply the negotiated msize cannot carry",
                    ));
                }
                if let Err(e) = write_message(conn, &bytes) {
                    break 'serve Err(e);
                }
            }
        }
    };
    server.close(handler);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::NOTAG;
    use crate::fcall::{FEAT_PAGE_MANIFEST, FEAT_RAS_CALLBACKS};
    use crate::frame::BAD_LENGTH;
    use crate::stat::DMDIR;

    /// A connection in memory: what the client wrote, and what the
    /// server answered.
    #[derive(Default)]
    struct Duplex {
        inbox: Vec<u8>,
        at: usize,
        outbox: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.inbox.len() - self.at);
            buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outbox.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// The oracle's server — the same one is written in C beside the
    /// donor's lib9p (srvharness.c) — over a handful of names, so that
    /// its answer is a function of the request alone.  `Sample` gives every
    /// function; `Bare` gives the four a handler must, so that the trait's
    /// own answers are what runs, as lib9p's are for a server that gives
    /// no `auth`, `open`, `create`, `remove` or `stat`.
    #[derive(Default)]
    struct Sample {
        wstats: bool,
        clunked: usize,
        ended: usize,
    }

    /// What a C string of the bytes is: to the first zero.
    fn c(bytes: &[u8]) -> &[u8] {
        let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
        &bytes[..end]
    }

    fn sample_attach(fid: &mut Fid<u32>, aname: &[u8]) -> Result<Qid> {
        if aname == b"fail" {
            return Err("no attach".into());
        }
        fid.aux = Some(c(aname).len() as u32);
        Ok(Qid::new(Qid::QTDIR, 1, 1))
    }

    fn sample_walk1(fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
        match name {
            b"ok" => Ok(Qid::new(Qid::QTFILE, 2, 2)),
            b"dir" => Ok(Qid::new(Qid::QTDIR, 3, 3)),
            b"me" => Ok(fid.qid),
            b"alias" => Ok(Qid::new(Qid::QTFILE, 6, 6)),
            b"four" => Ok(Qid::new(Qid::QTFILE, 4, 4)),
            b"five" => Ok(Qid::new(Qid::QTFILE, 5, 5)),
            b"ten" => Ok(Qid::new(Qid::QTFILE, 10, 10)),
            b"err" => Err("no err".into()),
            b"bad" => Err(String::new()),
            b"" => Err("empty name".into()),
            other => Err(format!("no {}", String::from_utf8_lossy(c(other)))),
        }
    }

    fn sample_read(fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if fid.qid.path == 10 {
            return Err("no read".into());
        }
        let base = if fid.qid.is_dir() { 200u64 } else { 100 };
        let offset = u64::try_from(offset).map_err(|_| "negative".to_string())?;
        let n = if offset < base { (buf.len() as u64).min(base - offset) as usize } else { 0 };
        for (i, byte) in buf[..n].iter_mut().enumerate() {
            *byte = (offset + i as u64) as u8;
        }
        Ok(n)
    }

    fn sample_write(fid: &mut Fid<u32>, data: &[u8]) -> Result<u32> {
        if fid.qid.is_dir() {
            return Err("is a directory".into());
        }
        if data.len() > 20 {
            return Err("too long".into());
        }
        Ok(data.len().min(15) as u32)
    }

    fn sample_wstat(stat: &Stat) -> Result<()> {
        Err(format!(
            "wstat {} {} {}",
            stat.length,
            stat.mode,
            String::from_utf8_lossy(c(&stat.name))
        ))
    }

    impl Handler for Sample {
        type Aux = u32;

        fn name(&self) -> &str {
            "sample"
        }

        fn auth(&mut self, _fid: &mut Fid<u32>, uname: &[u8], _aname: &[u8]) -> Result<Qid> {
            if uname == b"none" { Err("no auth".into()) } else { Ok(Qid::new(Qid::QTAUTH, 4, 4)) }
        }

        fn attach(&mut self, fid: &mut Fid<u32>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
            sample_attach(fid, aname)
        }

        fn clone(&mut self, from: &Fid<u32>, to: &mut Fid<u32>) -> Result<()> {
            // Attached at a name of five characters: refused.
            if from.aux == Some(5) {
                return Err("clone of five".into());
            }
            to.aux = from.aux;
            Ok(())
        }

        fn walk1(&mut self, fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
            sample_walk1(fid, name)
        }

        fn open(&mut self, fid: &mut Fid<u32>, _mode: u8) -> Result<(Qid, u32)> {
            match fid.qid.path {
                5 => Err("no open".into()),
                // A file that opens as a directory: the fid becomes one.
                6 => Ok((Qid::new(Qid::QTDIR, 7, 7), 0)),
                _ => Ok((fid.qid, 7)),
            }
        }

        fn create(
            &mut self,
            _fid: &mut Fid<u32>,
            name: &[u8],
            _perm: u32,
            _mode: u8,
        ) -> Result<(Qid, u32)> {
            match name {
                b"" => Err("no name".into()),
                b"dir" => Ok((Qid::new(Qid::QTDIR, 8, 8), 0)),
                _ => Ok((Qid::new(Qid::QTFILE, 9, 9), 0)),
            }
        }

        fn read(&mut self, fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
            sample_read(fid, offset, buf)
        }

        fn write(&mut self, fid: &mut Fid<u32>, _offset: i64, data: &[u8]) -> Result<u32> {
            sample_write(fid, data)
        }

        fn remove(&mut self, fid: &mut Fid<u32>) -> Result<()> {
            if fid.qid.is_dir() { Err("directory not removed".into()) } else { Ok(()) }
        }

        fn stat(&mut self, fid: &Fid<u32>) -> Result<Stat> {
            if fid.qid.path == 4 {
                return Err("no stat".into());
            }
            let dir = fid.qid.is_dir();
            Ok(Stat {
                qid: fid.qid,
                mode: if dir { DMDIR | 0o755 } else { 0o644 },
                atime: 1,
                mtime: 2,
                length: if dir { 0 } else { 100 },
                name: format!("n{}", fid.qid.path).into_bytes(),
                uid: fid.uid.clone(),
                gid: b"g".to_vec(),
                muid: Vec::new(),
                ..Stat::default()
            })
        }

        fn has_wstat(&self) -> bool {
            self.wstats
        }

        fn wstat(&mut self, _fid: &mut Fid<u32>, stat: &Stat) -> Result<()> {
            sample_wstat(stat)
        }

        fn clunked(&mut self, _fid: Fid<u32>) {
            self.clunked += 1;
        }

        fn ended(&mut self) {
            self.ended += 1;
        }
    }

    /// The server that gives the four a handler must — `attach`, `walk1`,
    /// `read` and `write` — and of the rest at most a wstat.
    #[derive(Default)]
    struct Bare {
        wstats: bool,
        clunked: usize,
        ended: usize,
    }

    impl Handler for Bare {
        type Aux = u32;

        fn name(&self) -> &str {
            "sample"
        }

        fn attach(&mut self, fid: &mut Fid<u32>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
            sample_attach(fid, aname)
        }

        fn walk1(&mut self, fid: &mut Fid<u32>, name: &[u8]) -> Result<Qid> {
            sample_walk1(fid, name)
        }

        fn read(&mut self, fid: &mut Fid<u32>, offset: i64, buf: &mut [u8]) -> Result<usize> {
            sample_read(fid, offset, buf)
        }

        fn write(&mut self, fid: &mut Fid<u32>, _offset: i64, data: &[u8]) -> Result<u32> {
            sample_write(fid, data)
        }

        fn has_wstat(&self) -> bool {
            self.wstats
        }

        fn wstat(&mut self, _fid: &mut Fid<u32>, stat: &Stat) -> Result<()> {
            sample_wstat(stat)
        }

        fn clunked(&mut self, _fid: Fid<u32>) {
            self.clunked += 1;
        }

        fn ended(&mut self) {
            self.ended += 1;
        }
    }

    /// A conversation: the requests' bytes are the client's, and the
    /// server's answers come back as messages.
    fn talk_with<H: Handler<Aux = u32>>(
        stream: &[u8],
        handler: &mut H,
    ) -> (io::Result<()>, Vec<Msg>) {
        let mut conn = Duplex { inbox: stream.to_vec(), ..Duplex::default() };
        let result = serve(&mut conn, handler);
        let mut replies = Vec::new();
        let mut rest = conn.outbox.as_slice();
        while !rest.is_empty() {
            let (reply, took) = Msg::decode(rest).expect("a whole reply");
            replies.push(reply);
            rest = &rest[took..];
        }
        (result, replies)
    }

    fn talk(stream: &[u8], wstats: bool) -> (io::Result<()>, Vec<Msg>, Sample) {
        let mut sample = Sample { wstats, ..Sample::default() };
        let (result, replies) = talk_with(stream, &mut sample);
        (result, replies, sample)
    }

    fn wire(requests: &[Msg]) -> Vec<u8> {
        let mut stream = Vec::new();
        for request in requests {
            stream.extend_from_slice(&request.to_vec().unwrap());
        }
        stream
    }

    /// The answers to the requests, with the loop's own outcome unsaid.
    fn answers(requests: &[Msg]) -> Vec<Msg> {
        talk(&wire(requests), false).1
    }

    fn attach(fid: u32, tag: u16) -> Msg {
        Msg::Tattach { tag, fid, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() }
    }

    fn error(tag: u16, words: &str) -> Msg {
        Msg::Rerror { tag, ename: words.as_bytes().to_vec() }
    }

    fn root() -> Qid {
        Qid::new(Qid::QTDIR, 1, 1)
    }

    #[test]
    fn a_new_classic_tversion_restarts_an_extended_connection() {
        use crate::ext::{decode_ext_msg, encode_ext_msg};
        use crate::fcall::VERSION_EXTENDED;
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };
        let mut stream = wire(&[version.clone()]);
        stream.extend_from_slice(&encode_ext_msg(&attach(1, 1), &Exts::default()).unwrap());
        stream.extend_from_slice(&wire(&[version]));
        stream.extend_from_slice(&encode_ext_msg(&attach(1, 2), &Exts::default()).unwrap());
        let mut sample = Sample::default();
        let mut conn = Duplex { inbox: stream, ..Duplex::default() };
        serve(&mut conn, &mut sample).expect("a restarted conversation is served");
        let mut rest = conn.outbox.as_slice();
        let plain = |rest: &[u8]| {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            (Msg::decode(&rest[..size]).unwrap().0, size)
        };
        let extended = |rest: &[u8]| {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            (decode_ext_msg(&rest[..size]).unwrap().0, size)
        };
        let (first, took) = plain(rest);
        assert!(matches!(first, Msg::Rversion { .. }));
        rest = &rest[took..];
        let (reply, took) = extended(rest);
        assert!(matches!(reply, Msg::Rattach { .. }), "first session attaches: {reply:?}");
        rest = &rest[took..];
        let (restarted, took) = plain(rest);
        assert!(matches!(restarted, Msg::Rversion { .. }), "new Tversion is answered");
        rest = &rest[took..];
        let (reply, took) = extended(rest);
        assert!(
            matches!(reply, Msg::Rattach { .. }),
            "the restarted session reuses fid 1: {reply:?}"
        );
        assert_eq!(rest.len(), took);
        assert_eq!(
            sample.clunked, 2,
            "both the old session's fid and the final session's fid are clunked"
        );
        assert_eq!(sample.ended, 1, "the connection ends only once");
    }

    #[test]
    fn a_version_is_answered_and_its_size_taken() {
        let asked = Msg::Tversion { tag: NOTAG, msize: 8216, version: b"9P2000".to_vec() };
        assert_eq!(
            answers(&[asked]),
            vec![Msg::Rversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() }]
        );
        // Anything not beginning "9P" is answered "unknown", with no size.
        let asked = Msg::Tversion { tag: 1, msize: 99, version: b"9P2000.L".to_vec() };
        assert_eq!(
            answers(&[asked.clone()]),
            vec![Msg::Rversion { tag: 1, msize: 99, version: VERSION.to_vec() }]
        );
        // Anything else is answered "unknown" — with no size, so the donor
        // has no room for that answer either and dies there: here the
        // conversation ends the same way, with nothing said.
        let asked = Msg::Tversion { tag: 2, msize: 99, version: b"unknown".to_vec() };
        let (result, replies, _) = talk(&wire(&[asked]), false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
    }

    #[test]
    fn version_feature_tails_are_negotiated_and_legacy_stays_unchanged() {
        let mut server = Server::<Sample>::new();
        server.set_supported_features(FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK);
        server.set_epoch(9);
        let (reply, _) = server.handle_extended(
            Msg::Tversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() },
            &mut Sample::default(),
        );
        assert_eq!(reply, Msg::Rversion { tag: NOTAG, msize: 8216, version: VERSION.to_vec() });
        assert_eq!(reply.to_vec().unwrap().len(), 19);

        let offer = FEAT_DATAGRAM_WINDOW
            | FEAT_SACK_NACK
            | FEAT_MULTIPATH
            | FEAT_RAS_CALLBACKS
            | FEAT_PAGE_MANIFEST
            | (1 << 6)
            | (1 << 10);
        let (reply, _) = server.handle_extended(
            Msg::TversionFeature {
                tag: 0x1234,
                msize: 8216,
                version: VERSION.to_vec(),
                feature_mask: offer,
            },
            &mut Sample::default(),
        );
        let expected = FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK;
        assert_eq!(
            reply,
            Msg::RversionFeature {
                tag: 0x1234,
                msize: 8216,
                version: VERSION.to_vec(),
                epoch: 9,
                feature_mask: expected,
            }
        );
        let bytes = reply.to_vec().unwrap();
        assert_eq!(bytes.len(), 25);
        assert_eq!(&bytes[19..21], &9u16.to_le_bytes());
        assert_eq!(&bytes[21..25], &expected.to_le_bytes());

        let asked = Msg::TversionFeature {
            tag: NOTAG,
            msize: 8216,
            version: VERSION.to_vec(),
            feature_mask: FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK,
        };
        let (result, replies, _) = talk(&wire(&[asked]), false);
        result.unwrap();
        assert_eq!(
            replies,
            vec![Msg::RversionFeature {
                tag: NOTAG,
                msize: 8216,
                version: VERSION.to_vec(),
                epoch: 0,
                feature_mask: 0,
            }]
        );

        let asked = Msg::TversionFeature {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
            feature_mask: FEAT_DATAGRAM_WINDOW,
        };
        let (result, replies, _) = talk(&wire(&[asked]), false);
        result.unwrap();
        assert_eq!(
            replies,
            vec![Msg::RversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                epoch: 0,
                feature_mask: 0,
            }]
        );
    }

    #[test]
    fn version_feature_dependency_closure_clears_dependents_without_prerequisites() {
        let mut server = Server::<Sample>::new();
        server.set_supported_features(
            FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH | FEAT_RAS_CALLBACKS,
        );
        let negotiate = |server: &mut Server<Sample>, offer: u32| {
            let (reply, _) = server.handle_extended(
                Msg::TversionFeature {
                    tag: 0x77,
                    msize: 8192,
                    version: VERSION.to_vec(),
                    feature_mask: offer,
                },
                &mut Sample::default(),
            );
            match reply {
                Msg::RversionFeature { feature_mask, .. } => feature_mask,
                other => panic!("expected feature-aware Rversion, got {other:?}"),
            }
        };
        assert_eq!(negotiate(&mut server, FEAT_SACK_NACK | FEAT_MULTIPATH), 0);
        assert_eq!(
            negotiate(&mut server, FEAT_MULTIPATH | FEAT_DATAGRAM_WINDOW),
            FEAT_DATAGRAM_WINDOW
        );
        assert_eq!(
            negotiate(
                &mut server,
                FEAT_MULTIPATH
                    | FEAT_SACK_NACK
                    | FEAT_DATAGRAM_WINDOW
                    | FEAT_RAS_CALLBACKS
            ),
            FEAT_MULTIPATH | FEAT_SACK_NACK | FEAT_DATAGRAM_WINDOW | FEAT_RAS_CALLBACKS
        );
        server.set_supported_features(FEAT_KNOWN | (1 << 6) | (1 << 15));
        assert_eq!(negotiate(&mut server, 0xFFFF_FFFF), FEAT_KNOWN);
    }

    #[test]
    fn a_bad_version_tail_ends_the_conversation() {
        let mut body = Vec::new();
        body.extend_from_slice(&8216u32.to_le_bytes());
        body.extend_from_slice(&(VERSION.len() as u16).to_le_bytes());
        body.extend_from_slice(VERSION);
        body.extend_from_slice(&[0u8; 3]);
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&((HEADER_LEN + body.len()) as u32).to_le_bytes());
        bytes.push(100);
        bytes.extend_from_slice(&NOTAG.to_le_bytes());
        bytes.extend_from_slice(&body);
        let (result, replies, _) = talk(&bytes, false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a message that is not one");
    }

    #[test]
    fn a_reply_the_negotiated_size_cannot_carry_ends_the_conversation() {
        // 19 bytes is the least that carries the answer to a version — and
        // a Tflush after it, 9 bytes, is answered in 7.
        let requests = vec![
            Msg::Tversion { tag: 0, msize: 19, version: VERSION.to_vec() },
            Msg::Tflush { tag: 1, oldtag: 0 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert_eq!(replies.len(), 2);
        result.unwrap();
        // With 18 the donor aborts before writing a byte.
        let (result, replies, _) =
            talk(&wire(&[Msg::Tversion { tag: 0, msize: 18, version: VERSION.to_vec() }]), false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
        // An answer too long for a small size: the ones before it are said.
        // Every answer here is at most 28 bytes but the last, a stat of the
        // root: 7 + 2 + 58.
        assert_eq!(stat_of(root()).len(), 58);
        let requests = vec![
            Msg::Tversion { tag: 0, msize: 60, version: VERSION.to_vec() },
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            Msg::Tclunk { tag: 3, fid: 1 },
            // 7 + "unknown fid" is 19.
            Msg::Tstat { tag: 4, fid: 1 },
            Msg::Tattach {
                tag: 5,
                fid: 0,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            Msg::Topen { tag: 6, fid: 0, mode: 0 },
            // 7 + "cannot clone open fid" is 28.
            Msg::Twalk { tag: 7, fid: 0, newfid: 2, wname: vec![] },
            Msg::Tstat { tag: 8, fid: 0 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert_eq!(replies.len(), 8);
        assert_eq!(replies[7], error(7, "cannot clone open fid"));
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
    }

    fn file2() -> Qid {
        Qid::new(Qid::QTFILE, 2, 2)
    }

    fn dir3() -> Qid {
        Qid::new(Qid::QTDIR, 3, 3)
    }

    fn stat_of(qid: Qid) -> Vec<u8> {
        let dir = qid.is_dir();
        Stat {
            qid,
            mode: if dir { DMDIR | 0o755 } else { 0o644 },
            atime: 1,
            mtime: 2,
            length: if dir { 0 } else { 100 },
            name: format!("n{}", qid.path).into_bytes(),
            uid: b"glenda".to_vec(),
            gid: b"g".to_vec(),
            ..Stat::default()
        }
        .to_vec()
        .unwrap()
    }

    fn bytes(range: std::ops::Range<u64>) -> Vec<u8> {
        range.map(|n| n as u8).collect()
    }

    #[test]
    fn the_default_msize_cuts_a_read_and_an_unknown_one_cuts_all() {
        // The default is 16 KiB and a head's room, 16400 bytes: a read of
        // 65536 gets a buffer of 16376 — and the file has 100.
        let requests = vec![
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
            Msg::Tread { tag: 4, fid: 1, offset: 0, count: 65_536 },
            // 16000 bytes of data fit a message; more than 20 the handler refuses.
            Msg::Twrite { tag: 5, fid: 1, offset: 0, data: vec![7; 16_000] },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rwalk { tag: 2, wqid: vec![file2()] },
                Msg::Ropen { tag: 3, qid: file2(), iounit: 7 },
                Msg::Rread { tag: 4, data: bytes(0..100) },
                error(5, "too long"),
            ]
        );
        // A version that asks for messages of 30 bytes leaves a read 6:
        // the handler is given 6, and answers 6.
        let mut requests = vec![
            Msg::Tversion { tag: 0, msize: 30, version: VERSION.to_vec() },
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
            Msg::Tread { tag: 4, fid: 1, offset: 0, count: 100 },
            // A message itself is bounded the same way: 100 bytes of data
            // do not fit 30, and the conversation ends with the donor's error.
            Msg::Twrite { tag: 5, fid: 1, offset: 0, data: vec![1; 100] },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert_eq!(replies[4], Msg::Rread { tag: 4, data: bytes(0..6) });
        assert_eq!(replies.len(), 5);
        assert_eq!(result.unwrap_err().to_string(), BAD_LENGTH);
        // With 6 bytes of data it is a write of 6.
        requests.truncate(5);
        requests.push(Msg::Twrite { tag: 5, fid: 1, offset: 0, data: vec![1; 6] });
        assert_eq!(answers(&requests)[5], Msg::Rwrite { tag: 5, count: 6 });
    }

    #[test]
    fn a_walk_clones_and_walks_and_says_no() {
        let walk = |tag, from, to, names: &[&[u8]]| Msg::Twalk {
            tag,
            fid: from,
            newfid: to,
            wname: names.iter().map(|n| n.to_vec()).collect(),
        };
        let requests = vec![
            attach(0, 1),
            // A clone: the new fid is where the old one is.
            walk(2, 0, 1, &[]),
            // Two elements in one walk to a new fid.
            walk(3, 0, 2, &[b"dir", b"ok"]),
            // A clone of a fid not known.
            walk(4, 9, 3, &[]),
            // The same fid with one element.
            walk(5, 1, 1, &[b"dir"]),
            // An unknown name first: the error, and the new fid is gone.
            walk(6, 0, 3, &[b"nope"]),
            Msg::Tstat { tag: 7, fid: 3 },
            // A known one then an unknown: a partial walk answers its qids,
            // and the new fid is gone all the same.
            walk(8, 0, 3, &[b"dir", b"nope"]),
            Msg::Tstat { tag: 9, fid: 3 },
            // Two elements in place: the donor has not implemented it.
            walk(10, 1, 1, &[b"ok", b"nope"]),
            // The fid is where it was: the directory.
            Msg::Tstat { tag: 11, fid: 1 },
            walk(12, 1, 1, &[b"ok", b"me"]),
            // From a directory, a name walks.
            walk(13, 1, 4, &[b"ok"]),
            // Into a fid that exists.
            walk(14, 0, 1, &[b"dir"]),
            // A refusal with no words is an Rerror with an empty name.
            walk(15, 0, 5, &[b"bad"]),
            walk(16, 0, 6, &[b""]),
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rwalk { tag: 2, wqid: vec![] },
                Msg::Rwalk { tag: 3, wqid: vec![dir3(), file2()] },
                error(4, "unknown fid"),
                Msg::Rwalk { tag: 5, wqid: vec![dir3()] },
                error(6, "no nope"),
                error(7, "unknown fid"),
                Msg::Rwalk { tag: 8, wqid: vec![dir3()] },
                error(9, "unknown fid"),
                error(10, "lib9p: unused documented feature not implemented"),
                Msg::Rstat { tag: 11, stat: stat_of(dir3()) },
                error(12, "lib9p: unused documented feature not implemented"),
                Msg::Rwalk { tag: 13, wqid: vec![file2()] },
                error(14, "duplicate fid"),
                error(15, ""),
                error(16, "empty name"),
            ]
        );
    }

    #[test]
    fn an_open_fid_cannot_be_cloned_or_opened_twice() {
        let requests = vec![
            attach(0, 1),
            Msg::Topen { tag: 2, fid: 0, mode: OREAD },
            // Open already: before anything else is looked at.
            Msg::Topen { tag: 3, fid: 0, mode: OWRITE },
            Msg::Twalk { tag: 4, fid: 0, newfid: 1, wname: vec![] },
            Msg::Tcreate { tag: 5, fid: 0, name: b"x".to_vec(), perm: 0o644, mode: OREAD },
            Msg::Tclunk { tag: 6, fid: 0 },
            attach(0, 7),
            // A directory opens for reading alone: truncation is a write.
            Msg::Topen { tag: 8, fid: 0, mode: OWRITE },
            Msg::Topen { tag: 9, fid: 0, mode: OREAD | OTRUNC },
            Msg::Topen { tag: 10, fid: 0, mode: OREAD | ORCLOSE },
            Msg::Tstat { tag: 11, fid: 9 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Ropen { tag: 2, qid: root(), iounit: 7 },
                error(3, "9P protocol botch"),
                error(4, "cannot clone open fid"),
                error(5, "9P protocol botch"),
                Msg::Rclunk { tag: 6 },
                Msg::Rattach { tag: 7, qid: root() },
                error(8, "is a directory"),
                error(9, "is a directory"),
                Msg::Ropen { tag: 10, qid: root(), iounit: 7 },
                error(11, "unknown fid"),
            ]
        );
    }

    #[test]
    fn the_open_mode_is_the_donor_char() {
        let requests = vec![
            attach(0, 1),
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            // An open mode of 0xff is -1 in the donor's char: the fid is
            // not open again, and opens twice.
            Msg::Topen { tag: 3, fid: 1, mode: 0xff },
            Msg::Topen { tag: 4, fid: 1, mode: 0xff },
            // -1 & 3 is OEXEC: the fid reads.
            Msg::Tread { tag: 5, fid: 1, offset: 0, count: 10 },
            // And does not write: the donor prints its -1 in decimal, as
            // its format says, with an x after it.
            Msg::Twrite { tag: 6, fid: 1, offset: 0, data: b"x".to_vec() },
            // 0x80 is -128, whose low bits are OREAD.
            Msg::Topen { tag: 7, fid: 1, mode: 0x80 },
            Msg::Twrite { tag: 8, fid: 1, offset: 0, data: b"x".to_vec() },
            Msg::Tread { tag: 9, fid: 1, offset: 0, count: 4 },
            // A fid never opened.
            attach(2, 10),
            Msg::Twrite { tag: 11, fid: 2, offset: 0, data: b"x".to_vec() },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rwalk { tag: 2, wqid: vec![file2()] },
                Msg::Ropen { tag: 3, qid: file2(), iounit: 7 },
                Msg::Ropen { tag: 4, qid: file2(), iounit: 7 },
                Msg::Rread { tag: 5, data: bytes(0..10) },
                error(6, "write on fid with open mode 0x4294967295x"),
                Msg::Ropen { tag: 7, qid: file2(), iounit: 7 },
                error(8, "write on fid with open mode 0x4294967168x"),
                Msg::Rread { tag: 9, data: bytes(0..4) },
                Msg::Rattach { tag: 10, qid: root() },
                error(11, "write on fid with open mode 0x4294967295x"),
            ]
        );
    }

    #[test]
    fn reads_and_writes_are_checked_and_cut() {
        let requests = vec![
            attach(0, 1),
            Msg::Topen { tag: 2, fid: 0, mode: OREAD },
            // A directory reads from 0 and then from where it got to.
            Msg::Tread { tag: 3, fid: 0, offset: 1, count: 10 },
            Msg::Tread { tag: 4, fid: 0, offset: 0, count: 10 },
            Msg::Tread { tag: 5, fid: 0, offset: 10, count: 10 },
            Msg::Tread { tag: 6, fid: 0, offset: 20, count: 10 },
            // Not where it got to: bad offset.
            Msg::Tread { tag: 7, fid: 0, offset: 5, count: 10 },
            // A negative offset and a count over thirty-one bits.
            Msg::Tread { tag: 8, fid: 0, offset: -1, count: 10 },
            Msg::Tread { tag: 9, fid: 0, offset: 0, count: 0x8000_0000 },
            // A directory does not write.
            Msg::Twrite { tag: 10, fid: 0, offset: 0, data: b"a".to_vec() },
            Msg::Tclunk { tag: 11, fid: 0 },
            attach(0, 12),
            Msg::Twalk { tag: 13, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
            // Opened for writing, a fid does not read.
            Msg::Topen { tag: 14, fid: 1, mode: OWRITE },
            Msg::Tread { tag: 15, fid: 1, offset: 0, count: 10 },
            Msg::Twrite { tag: 16, fid: 1, offset: -1, data: b"a".to_vec() },
            Msg::Twrite { tag: 17, fid: 1, offset: 0, data: b"abcdef".to_vec() },
            // A file that opens as a directory reads as one, from 0 on:
            // 200 bytes of it.
            Msg::Twalk { tag: 18, fid: 0, newfid: 2, wname: vec![b"alias".to_vec()] },
            Msg::Topen { tag: 19, fid: 2, mode: OREAD },
            Msg::Tread { tag: 20, fid: 2, offset: 190, count: 20 },
            Msg::Tread { tag: 21, fid: 2, offset: 0, count: 20 },
            Msg::Tread { tag: 22, fid: 2, offset: 20, count: 300 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Ropen { tag: 2, qid: root(), iounit: 7 },
                error(3, "bad offset"),
                Msg::Rread { tag: 4, data: bytes(0..10) },
                Msg::Rread { tag: 5, data: bytes(10..20) },
                Msg::Rread { tag: 6, data: bytes(20..30) },
                error(7, "bad offset"),
                error(8, "bad offset"),
                error(9, "9P protocol botch"),
                error(10, "write on fid with open mode 0x0x"),
                Msg::Rclunk { tag: 11 },
                Msg::Rattach { tag: 12, qid: root() },
                Msg::Rwalk { tag: 13, wqid: vec![file2()] },
                Msg::Ropen { tag: 14, qid: file2(), iounit: 7 },
                error(15, "9P protocol botch"),
                error(16, "9P protocol botch"),
                Msg::Rwrite { tag: 17, count: 6 },
                Msg::Rwalk { tag: 18, wqid: vec![Qid::new(Qid::QTFILE, 6, 6)] },
                Msg::Ropen { tag: 19, qid: Qid::new(Qid::QTDIR, 7, 7), iounit: 0 },
                error(20, "bad offset"),
                Msg::Rread { tag: 21, data: bytes(0..20) },
                Msg::Rread { tag: 22, data: bytes(20..200) },
            ]
        );
    }

    #[test]
    fn create_remove_stat_and_wstat_have_the_donor_words() {
        let untouched = Stat {
            r#type: 0xffff,
            dev: 0xffff_ffff,
            qid: Qid::new(0xff, 0xffff_ffff, u64::MAX),
            mode: 0xffff_ffff,
            ..Stat::default()
        };
        let wstat = |tag: u16, fid: u32, stat: &[u8]| Msg::Twstat { tag, fid, stat: stat.to_vec() };
        // A record with a byte after it.
        let mut long = untouched.to_vec().unwrap();
        long.push(0);
        let requests = vec![
            attach(0, 1),
            Msg::Tcreate { tag: 2, fid: 0, name: b"".to_vec(), perm: 0o644, mode: OREAD },
            // The fid becomes the new directory, open.
            Msg::Tcreate { tag: 3, fid: 0, name: b"dir".to_vec(), perm: 0o755, mode: OREAD },
            Msg::Tcreate { tag: 4, fid: 0, name: b"f".to_vec(), perm: 0o644, mode: OREAD },
            // A directory is not removed; the fid is gone all the same.
            Msg::Tremove { tag: 5, fid: 0 },
            Msg::Tremove { tag: 6, fid: 0 },
            wstat(7, 0, &untouched.to_vec().unwrap()),
            attach(0, 8),
            Msg::Tstat { tag: 9, fid: 0 },
            // To a server with no wstat, the record is not read: a record
            // that is not one, with and without a byte after it, and a
            // whole one, are all refused alike.
            wstat(10, 0, &[1, 2, 3]),
            wstat(11, 0, &long),
            wstat(12, 0, &untouched.to_vec().unwrap()),
            // No record at all.
            wstat(13, 0, &[]),
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                error(2, "no name"),
                Msg::Rcreate { tag: 3, qid: Qid::new(Qid::QTDIR, 8, 8), iounit: 0 },
                error(4, "9P protocol botch"),
                error(5, "directory not removed"),
                error(6, "unknown fid"),
                error(7, "unknown fid"),
                Msg::Rattach { tag: 8, qid: root() },
                Msg::Rstat { tag: 9, stat: stat_of(root()) },
                error(10, "wstat prohibited"),
                error(11, "wstat prohibited"),
                error(12, "wstat prohibited"),
                error(13, "wstat prohibited"),
            ]
        );
    }

    #[test]
    fn what_the_handler_refuses_leaves_the_fid_where_it_was() {
        // An attach, a clone, a stat, an open and a read refused by the
        // handler: the handler's words, and each fid where the donor's
        // `r*` function leaves it.
        let at = |fid: u32, aname: &[u8], tag: u16| Msg::Tattach {
            tag,
            fid,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: aname.to_vec(),
        };
        let there = |fid: u32, name: &[u8], tag: u16| Msg::Twalk {
            tag,
            fid,
            newfid: fid,
            wname: vec![name.to_vec()],
        };
        let requests = vec![
            at(0, b"fail", 1),
            // Gone again.
            Msg::Tstat { tag: 2, fid: 0 },
            at(0, b"12345", 3),
            // A clone of a fid attached at five characters: refused before
            // any step, and the new fid is gone.
            Msg::Twalk { tag: 4, fid: 0, newfid: 1, wname: vec![] },
            Msg::Tstat { tag: 5, fid: 1 },
            Msg::Twalk { tag: 6, fid: 0, newfid: 2, wname: vec![b"four".to_vec()] },
            Msg::Tstat { tag: 7, fid: 2 },
            // In place is no clone.
            there(0, b"four", 8),
            Msg::Tstat { tag: 9, fid: 0 },
            at(10, b"12345", 10),
            there(10, b"five", 11),
            Msg::Topen { tag: 12, fid: 10, mode: OREAD },
            // Still not open: this is not a second open.
            Msg::Topen { tag: 13, fid: 10, mode: OWRITE },
            at(20, b"", 14),
            there(20, b"ten", 15),
            Msg::Topen { tag: 16, fid: 20, mode: ORDWR },
            Msg::Tread { tag: 17, fid: 20, offset: 0, count: 10 },
            // A write of it is the handler's to take.
            Msg::Twrite { tag: 18, fid: 20, offset: 0, data: b"a".to_vec() },
        ];
        let (result, replies, sample) = talk(&wire(&requests), false);
        result.unwrap();
        let four = Qid::new(Qid::QTFILE, 4, 4);
        let five = Qid::new(Qid::QTFILE, 5, 5);
        let ten = Qid::new(Qid::QTFILE, 10, 10);
        assert_eq!(
            replies,
            vec![
                error(1, "no attach"),
                error(2, "unknown fid"),
                Msg::Rattach { tag: 3, qid: root() },
                error(4, "clone of five"),
                error(5, "unknown fid"),
                error(6, "clone of five"),
                error(7, "unknown fid"),
                Msg::Rwalk { tag: 8, wqid: vec![four] },
                error(9, "no stat"),
                Msg::Rattach { tag: 10, qid: root() },
                Msg::Rwalk { tag: 11, wqid: vec![five] },
                error(12, "no open"),
                error(13, "no open"),
                Msg::Rattach { tag: 14, qid: root() },
                Msg::Rwalk { tag: 15, wqid: vec![ten] },
                Msg::Ropen { tag: 16, qid: ten, iounit: 7 },
                error(17, "no read"),
                Msg::Rwrite { tag: 18, count: 1 },
            ]
        );
        // The attach refused, the two clones refused, and the three left.
        assert_eq!((sample.clunked, sample.ended), (6, 1));
    }

    #[test]
    fn wstat_may_not_change_what_cannot_change() {
        // Everything says "don't touch".
        let untouched = Stat {
            r#type: 0xffff,
            dev: 0xffff_ffff,
            qid: Qid::new(0xff, 0xffff_ffff, u64::MAX),
            mode: 0xffff_ffff,
            ..Stat::default()
        };
        // What the sample answers a record it is given: computed here from
        // the same record, so that the expectation is not typed.
        fn given(stat: &Stat) -> String {
            format!(
                "wstat {} {} {}",
                stat.length,
                stat.mode,
                String::from_utf8_lossy(c(&stat.name))
            )
        }
        // A record that passes the loop's checks, and one for each check.
        let whole = untouched.clone();
        let shorter = Stat { length: -1, ..untouched.clone() };
        let renamed = Stat { name: b"new".to_vec(), ..untouched.clone() };
        let no_muid = Stat { muid: vec![0, b'm'], ..untouched.clone() };
        let still_dir = Stat { mode: DMDIR | 0o700, ..untouched.clone() };
        let cases: Vec<(Stat, String)> = vec![
            (whole.clone(), given(&whole)),
            (Stat { r#type: 1, ..untouched.clone() }, "wstat -- attempt to change type".into()),
            (Stat { dev: 1, ..untouched.clone() }, "wstat -- attempt to change dev".into()),
            (
                Stat { qid: Qid::new(0xfe, 0xffff_ffff, u64::MAX), ..untouched.clone() },
                "wstat -- attempt to change qid".into(),
            ),
            (
                Stat { qid: Qid::new(0xff, 1, u64::MAX), ..untouched.clone() },
                "wstat -- attempt to change qid".into(),
            ),
            (
                Stat { qid: Qid::new(0xff, 0xffff_ffff, 1), ..untouched.clone() },
                "wstat -- attempt to change qid".into(),
            ),
            (
                Stat { muid: b"m".to_vec(), ..untouched.clone() },
                "wstat -- attempt to change muid".into(),
            ),
            // A zero first is the empty string to the donor.
            (no_muid.clone(), given(&no_muid)),
            (
                Stat { mode: 0o644, ..untouched.clone() },
                "wstat -- attempt to change DMDIR bit".into(),
            ),
            // The directory bit, kept.
            (still_dir.clone(), given(&still_dir)),
            (shorter.clone(), given(&shorter)),
            (renamed.clone(), given(&renamed)),
        ];
        let mut requests = vec![attach(0, 1)];
        let mut expected = vec![Msg::Rattach { tag: 1, qid: root() }];
        // No record at all: the donor reads none of it, which is all of it,
        // and its own zeros are a change of type.
        requests.push(Msg::Twstat { tag: 90, fid: 0, stat: Vec::new() });
        expected.push(error(90, "wstat -- attempt to change type"));
        for (i, (stat, words)) in cases.iter().enumerate() {
            let tag = 2 + i as u16;
            requests.push(Msg::Twstat { tag, fid: 0, stat: stat.to_vec().unwrap() });
            expected.push(error(tag, words));
        }
        let (result, replies, _) = talk(&wire(&requests), true);
        result.unwrap();
        assert_eq!(replies, expected);
    }

    #[test]
    fn every_fid_is_handed_over_once_and_the_end_is_said_once() {
        let (result, _, sample) = talk(
            &wire(&[
                attach(0, 1),
                attach(2, 2),
                Msg::Tclunk { tag: 3, fid: 2 },
                Msg::Tattach { tag: 4, fid: 3, afid: 9, uname: b"g".to_vec(), aname: b"".to_vec() },
                Msg::Tauth { tag: 5, afid: 4, uname: b"none".to_vec(), aname: b"".to_vec() },
                Msg::Twalk { tag: 6, fid: 0, newfid: 5, wname: vec![b"nope".to_vec()] },
                Msg::Twalk {
                    tag: 7,
                    fid: 0,
                    newfid: 6,
                    wname: vec![b"dir".to_vec(), b"nope".to_vec()],
                },
                Msg::Tremove { tag: 8, fid: 6 },
                // 0 is left at the end.
            ]),
            false,
        );
        result.unwrap();
        // 2 at its clunk, 3 and 5 and 6 refused, 4 refused, 0 at the end.
        assert_eq!((sample.clunked, sample.ended), (6, 1));
    }

    #[test]
    fn clunk_removes_the_fid_and_a_refused_fid_is_free_again() {
        let requests = vec![
            attach(0, 1),
            Msg::Tclunk { tag: 2, fid: 0 },
            Msg::Tclunk { tag: 3, fid: 0 },
            attach(0, 4),
            Msg::Tflush { tag: 5, oldtag: 1 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rclunk { tag: 2 },
                error(3, "unknown fid"),
                Msg::Rattach { tag: 4, qid: root() },
                Msg::Rflush { tag: 5 },
            ]
        );
    }

    #[test]
    fn what_ends_a_conversation() {
        // End of file: well.
        let (result, replies, sample) = talk(&wire(&[attach(0, 1)]), false);
        result.unwrap();
        assert_eq!(replies.len(), 1);
        assert_eq!((sample.clunked, sample.ended), (1, 1));
        // Nothing at all: well, and still the end is said.
        let (result, _, sample) = talk(&[], false);
        result.unwrap();
        assert_eq!((sample.clunked, sample.ended), (0, 1));
        // However else it ends, the fid is handed back and the end said,
        // as the donor's srv() does before it returns: a message that is
        // not one.
        let stream = wire(&[attach(0, 1)]);
        let mut stream = stream;
        stream.extend_from_slice(&[5, 0, 0, 0, 109, 0]);
        let (result, _, sample) = talk(&stream, false);
        assert_eq!(result.unwrap_err().to_string(), "a message that is not one");
        assert_eq!((sample.clunked, sample.ended), (1, 1));
        // A reply's type as a request: an Rread of nothing.
        let rread = Msg::Rread { tag: 0, data: Vec::new() }.to_vec().unwrap();
        let (result, replies, sample) =
            talk(&wire(&[attach(0, 1)]).iter().chain(&rread).cloned().collect::<Vec<u8>>(), false);
        assert_eq!(replies.len(), 1);
        assert_eq!(result.unwrap_err().to_string(), "a reply's type as a request: Rread");
        assert_eq!((sample.clunked, sample.ended), (1, 1));
        // A length the buffer cannot hold.
        let (result, _, _) = talk(&[0xff, 0xff, 0xff, 0xff, 0, 0], false);
        assert_eq!(result.unwrap_err().to_string(), BAD_LENGTH);
    }

    #[test]
    fn auth_and_attach_need_a_free_fid_and_an_attach_a_known_afid() {
        let auth = |afid: u32, uname: &[u8], tag: u16| Msg::Tauth {
            tag,
            afid,
            uname: uname.to_vec(),
            aname: Vec::new(),
        };
        let to = |fid: u32, afid: u32, tag: u16| Msg::Tattach {
            tag,
            fid,
            afid,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        };
        let requests = vec![
            attach(0, 1),
            // An authentication to a fid that is not free: refused.
            auth(0, b"glenda", 2),
            // Refused by the handler: the fid is free again, and taken.
            auth(1, b"none", 3),
            auth(1, b"glenda", 4),
            auth(1, b"glenda", 5),
            // An attach through a fid nobody holds: refused, and gone again.
            to(2, 9, 6),
            Msg::Tstat { tag: 7, fid: 2 },
            // Through one that is held: the fid's qid is not the loop's to check.
            to(2, 1, 8),
            // An attach to a fid that is not free: refused, and that fid
            // untouched.
            attach(0, 9),
            Msg::Tstat { tag: 10, fid: 0 },
            attach(3, 11),
            // An authentication fid clunked, its number free again.
            Msg::Tclunk { tag: 12, fid: 1 },
            attach(1, 13),
        ];
        let (result, replies, sample) = talk(&wire(&requests), false);
        result.unwrap();
        assert_eq!(
            replies,
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                error(2, "duplicate fid"),
                error(3, "no auth"),
                Msg::Rauth { tag: 4, aqid: Qid::new(Qid::QTAUTH, 4, 4) },
                error(5, "duplicate fid"),
                error(6, "unknown fid"),
                error(7, "unknown fid"),
                Msg::Rattach { tag: 8, qid: root() },
                error(9, "duplicate fid"),
                Msg::Rstat { tag: 10, stat: stat_of(root()) },
                Msg::Rattach { tag: 11, qid: root() },
                Msg::Rclunk { tag: 12 },
                Msg::Rattach { tag: 13, qid: root() },
            ]
        );
        // The authentication refused, the attach refused, the one clunked,
        // and the four left.
        assert_eq!((sample.clunked, sample.ended), (7, 1));
    }

    #[test]
    fn a_fid_attached_in_its_own_name_is_known_to_itself() {
        // The donor allocates the fid before it looks the afid up.
        let own =
            Msg::Tattach { tag: 1, fid: 0, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
        let through =
            Msg::Tattach { tag: 2, fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
        assert_eq!(
            answers(&[own, through]),
            vec![Msg::Rattach { tag: 1, qid: root() }, Msg::Rattach { tag: 2, qid: root() }]
        );
        // A number nobody holds is still not known.
        let through =
            Msg::Tattach { tag: 3, fid: 2, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() };
        let (result, replies, _) = talk(&wire(&[through]), false);
        result.unwrap();
        assert_eq!(replies, vec![error(3, "unknown fid")]);
    }

    #[test]
    fn a_server_that_gives_the_four_a_handler_must_gets_the_donor_words() {
        // The trait's own answers, as lib9p's are for a server with no
        // auth, open, create, remove, stat or wstat.
        let requests = vec![
            attach(0, 1),
            Msg::Tauth { tag: 2, afid: 3, uname: b"glenda".to_vec(), aname: Vec::new() },
            attach(3, 3),
            // No open: the fid's own qid, and no iounit.
            Msg::Topen { tag: 4, fid: 3, mode: OREAD },
            Msg::Tcreate { tag: 5, fid: 0, name: b"x".to_vec(), perm: 0o644, mode: OWRITE },
            Msg::Tremove { tag: 6, fid: 0 },
            Msg::Tstat { tag: 7, fid: 3 },
            Msg::Twstat { tag: 8, fid: 3, stat: stat_of(root()) },
            // A read is the handler's.
            Msg::Tread { tag: 9, fid: 3, offset: 0, count: 10 },
        ];
        let mut bare = Bare::default();
        let (result, replies) = talk_with(&wire(&requests), &mut bare);
        result.unwrap();
        assert_eq!(
            replies,
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                error(2, "sample: authentication not required"),
                Msg::Rattach { tag: 3, qid: root() },
                Msg::Ropen { tag: 4, qid: root(), iounit: 0 },
                error(5, "create prohibited"),
                error(6, "remove prohibited"),
                error(7, "stat prohibited"),
                error(8, "wstat prohibited"),
                Msg::Rread { tag: 9, data: bytes(0..10) },
            ]
        );
        // The refused authentication's fid, the removed one, and the one
        // left at the end.
        assert_eq!((bare.clunked, bare.ended), (3, 1));
    }

    #[test]
    fn a_read_under_a_small_msize_has_what_its_reply_could_carry() {
        // 23 bytes carries a version, an attach and a read, and an attach
        // is answered in 20: nothing can be opened under it, and a fid not
        // open reads (the donor's -1 has OEXEC in its low bits).
        let attach =
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: Vec::new(), aname: Vec::new() };
        let requests = vec![
            Msg::Tversion { tag: NOTAG, msize: 23, version: VERSION.to_vec() },
            attach,
            Msg::Tread { tag: 2, fid: 0, offset: 0, count: 5 },
            // 11 + 12 is the whole msize.
            Msg::Tread { tag: 3, fid: 0, offset: 5, count: 12 },
            // The donor's cut compares against -1 read as unsigned here, so
            // it gives its handler all 13 — and aborts on the answer.  The
            // buffer is what the reply could carry.
            Msg::Tread { tag: 4, fid: 0, offset: 17, count: 13 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        result.unwrap();
        assert_eq!(
            replies,
            vec![
                Msg::Rversion { tag: NOTAG, msize: 23, version: VERSION.to_vec() },
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Rread { tag: 2, data: bytes(0..5) },
                Msg::Rread { tag: 3, data: bytes(5..17) },
                Msg::Rread { tag: 4, data: bytes(17..29) },
            ]
        );
        // An msize an Rread cannot be answered in: the conversation ends.
        let requests = vec![
            Msg::Tversion { tag: NOTAG, msize: 12, version: VERSION.to_vec() },
            Msg::Tread { tag: 2, fid: 0, offset: 0, count: 1 },
        ];
        let (result, replies, _) = talk(&wire(&requests), false);
        assert!(replies.is_empty());
        assert_eq!(result.unwrap_err().to_string(), "a reply the negotiated msize cannot carry");
    }

    /// A stream from its hex; `-` is none.
    fn unhex(hex: &str) -> Vec<u8> {
        fn value(c: u8) -> u8 {
            match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                _ => panic!("not hex"),
            }
        }
        if hex == "-" {
            return Vec::new();
        }
        hex.as_bytes().chunks(2).map(|pair| (value(pair[0]) << 4) | value(pair[1])).collect()
    }

    /// A stream as its hex.
    fn hex(bytes: &[u8]) -> String {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut hex = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            hex.push(DIGITS[(b >> 4) as usize] as char);
            hex.push(DIGITS[(b & 15) as usize] as char);
        }
        hex
    }

    /// A conversation served as the oracle's line says: the profile picks
    /// the server.  How it ended, the fids handed over, the end said, the
    /// answers as hex.
    fn served(profile: u8, stream: &[u8]) -> (String, usize, usize, String) {
        fn run<H: Handler<Aux = u32>>(
            stream: &[u8],
            handler: &mut H,
            counts: impl Fn(&H) -> (usize, usize),
        ) -> (String, usize, usize, String) {
            let mut conn = Duplex { inbox: stream.to_vec(), ..Duplex::default() };
            let outcome = match serve(&mut conn, handler) {
                Ok(()) => "done".to_string(),
                Err(e) => format!("err: {e}"),
            };
            let (clunked, ended) = counts(handler);
            (outcome, clunked, ended, hex(&conn.outbox))
        }
        if profile & 2 == 0 {
            run(stream, &mut Sample { wstats: profile & 1 == 1, ..Sample::default() }, |s| {
                (s.clunked, s.ended)
            })
        } else {
            run(stream, &mut Bare { wstats: profile & 1 == 1, ..Bare::default() }, |b| {
                (b.clunked, b.ended)
            })
        }
    }

    #[test]
    fn rewinding_a_directory_resets_diroffset_to_the_new_read() {
        let requests = vec![
            attach(0, 1),
            Msg::Topen { tag: 2, fid: 0, mode: OREAD },
            Msg::Tread { tag: 3, fid: 0, offset: 0, count: 10 },
            Msg::Tread { tag: 4, fid: 0, offset: 10, count: 10 },
            // Rewind to 0: diroffset must become 10, not 30.
            Msg::Tread { tag: 5, fid: 0, offset: 0, count: 10 },
            Msg::Tread { tag: 6, fid: 0, offset: 30, count: 10 },
            Msg::Tread { tag: 7, fid: 0, offset: 10, count: 10 },
        ];
        assert_eq!(
            answers(&requests),
            vec![
                Msg::Rattach { tag: 1, qid: root() },
                Msg::Ropen { tag: 2, qid: root(), iounit: 7 },
                Msg::Rread { tag: 3, data: bytes(0..10) },
                Msg::Rread { tag: 4, data: bytes(10..20) },
                Msg::Rread { tag: 5, data: bytes(0..10) },
                error(6, "bad offset"),
                Msg::Rread { tag: 7, data: bytes(10..20) },
            ]
        );
    }

    /// Each `tests/donor.txt` record captures a lib9p `srv()` conversation:
    /// profile, clunk count, client bytes, answers and expected outcome.
    /// A fatal donor error corresponds to a returned error here.
    #[test]
    fn the_donors_answers_to_the_scripted_conversations() {
        let mut lines = 0;
        for line in include_str!("../tests/donor.txt").lines().filter(|line| !line.starts_with('#'))
        {
            let mut fields = line.splitn(5, ' ');
            let profile: u8 = fields.next().unwrap().parse().unwrap();
            let clunked: usize = fields.next().unwrap().parse().unwrap();
            let stream = unhex(fields.next().unwrap());
            let answers = fields.next().unwrap();
            let answers = if answers == "-" { String::new() } else { answers.to_string() };
            let outcome = fields.next().unwrap().to_string();
            lines += 1;
            assert_eq!(served(profile, &stream), (outcome, clunked, 1, answers), "line {lines}");
        }
        assert_eq!(lines, 78);
    }
    struct ExtSample {
        lease: CallbackQueue,
        acked: Vec<(u64, u64, u8)>,
        ras_acked: Vec<(u16, u64, u8)>,
    }

    impl ExtSample {
        fn new() -> Self {
            Self { lease: CallbackQueue::new(), acked: Vec::new(), ras_acked: Vec::new() }
        }
        fn path_qid(&self, path: u64) -> Qid {
            let typ = if path == 1 { Qid::QTDIR } else { Qid::QTFILE };
            Qid::new(typ, 0, path)
        }
    }

    impl Handler for ExtSample {
        type Aux = ();
        fn attach(&mut self, fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> Result<Qid> {
            fid.qid = self.path_qid(1);
            Ok(fid.qid)
        }
        fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> Result<Qid> {
            fid.qid = match name {
                b"leased" => self.path_qid(2),
                b"stream" => self.path_qid(3),
                _ => return Err("file does not exist".into()),
            };
            Ok(fid.qid)
        }
        fn read(&mut self, _fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> Result<usize> {
            let data = b"hello extended";
            let start = offset.max(0) as usize;
            if start >= data.len() {
                return Ok(0);
            }
            let n = (data.len() - start).min(buf.len());
            buf[..n].copy_from_slice(&data[start..start + n]);
            Ok(n)
        }
        fn write(&mut self, _fid: &mut Fid<()>, _off: i64, data: &[u8]) -> Result<u32> {
            Ok(data.len() as u32)
        }
        fn stat(&mut self, fid: &Fid<()>) -> Result<Stat> {
            Ok(Stat { qid: fid.qid, mode: 0o644, name: b"x".to_vec(), ..Stat::default() })
        }
        fn volatility(&self, fid: &Fid<()>) -> VolatilityClass {
            match fid.qid.path {
                2 => VolatilityClass::Leased,
                3 => VolatilityClass::Volatile,
                _ => VolatilityClass::Leased,
            }
        }
        fn stream_marked(&self, fid: &Fid<()>) -> bool {
            fid.qid.path == 3
        }
        fn stream_open(&mut self, _fid: &mut Fid<()>, _id: u32, _flags: u16, _off: u64) -> Result<u32> {
            Ok(16)
        }
        fn stream_read(
            &mut self,
            _fid: &mut Fid<()>,
            _id: u32,
            offset: u64,
            count: u32,
            _deadline: Option<u64>,
        ) -> Result<Vec<u8>> {
            let data = b"stream-data";
            let start = offset as usize;
            if start >= data.len() {
                return Ok(Vec::new());
            }
            let n = (data.len() - start).min(count as usize);
            Ok(data[start..start + n].to_vec())
        }
        fn callback_queue(&self) -> Option<CallbackQueue> {
            Some(self.lease.clone())
        }
        fn lease_acked(&mut self, qid_path: u64, lease_gen: u64, status: u8) {
            self.acked.push((qid_path, lease_gen, status));
        }
        fn ras_acked(&mut self, tag: u16, event_seq: u64, status: u8) {
            self.ras_acked.push((tag, event_seq, status));
        }
    }

    fn classic(msg: &Msg) -> Vec<u8> {
        msg.to_vec().unwrap()
    }

    fn ext(msg: &Msg, exts: &Exts) -> Vec<u8> {
        encode_ext_msg(msg, exts).unwrap()
    }

    #[test]
    fn extended_conversation_serves_tlvs_compound_stream_and_revoke() {
        let mut input = Vec::new();
        input.extend_from_slice(&classic(&Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        }));
        input.extend_from_slice(&ext(
            &Msg::Tattach { tag: 1, fid: 1, afid: NOFID, uname: b"glenda".to_vec(), aname: b"".to_vec() },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"leased".to_vec()] },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::Topen { tag: 3, fid: 2, mode: OWRITE },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::Twrite { tag: 4, fid: 2, offset: 0, data: b"abc".to_vec() },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::RleaseAck { tag: 0x8000, qid_path: 2, lease_gen: 2, client_status: 0 },
            &Exts::default(),
        ));
        // Tcompound: walk stream -> open -> read -> clunk on FID_CURRENT.
        let mut ops = Vec::new();
        for (tag, msg) in [
            (10u16, Msg::Twalk { tag: 10, fid: 1, newfid: FID_CURRENT, wname: vec![b"stream".to_vec()] }),
            (11, Msg::Topen { tag: 11, fid: FID_CURRENT, mode: OREAD }),
            (12, Msg::Tread { tag: 12, fid: FID_CURRENT, offset: 0, count: 5 }),
            (13, Msg::Tclunk { tag: 13, fid: FID_CURRENT }),
        ] {
            ops.extend_from_slice(&classic(&msg));
            let _ = tag;
        }
        input.extend_from_slice(&ext(
            &Msg::Tcompound { tag: 20, num_ops: 4, op_stream: ops },
            &Exts::default(),
        ));
        // Walk and open the stream-marked file, then stream read and fin.
        input.extend_from_slice(&ext(
            &Msg::Twalk { tag: 30, fid: 1, newfid: 3, wname: vec![b"stream".to_vec()] },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::Topen { tag: 31, fid: 3, mode: OREAD },
            &Exts::default(),
        ));
        let handle = 3u64.to_le_bytes();
        input.extend_from_slice(&ext(
            &Msg::Tstream {
                tag: 32,
                fid_handle: handle,
                stream_id: 7,
                offset: 0,
                count: 0,
                flags: STREAM_OPEN_READ,
                data: Vec::new(),
            },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::Tstream {
                tag: 33,
                fid_handle: handle,
                stream_id: 7,
                offset: 0,
                count: 4,
                flags: STREAM_OPEN_READ | STREAM_DATA,
                data: Vec::new(),
            },
            &Exts::default(),
        ));
        input.extend_from_slice(&ext(
            &Msg::Tstream {
                tag: 34,
                fid_handle: handle,
                stream_id: 7,
                offset: 0,
                count: 0,
                flags: STREAM_FIN,
                data: Vec::new(),
            },
            &Exts::default(),
        ));

        let mut conn = Duplex { inbox: input, at: 0, outbox: Vec::new() };
        let mut handler = ExtSample::new();
        serve(&mut conn, &mut handler).unwrap();
        assert_eq!(handler.acked, vec![(2, 2, 0)]);

        let mut rest = conn.outbox.as_slice();
        let (rv, took) = Msg::decode(rest).unwrap();
        assert!(matches!(&rv, Msg::Rversion { version, .. } if version == VERSION_EXTENDED));
        rest = &rest[took..];
        let mut replies = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            let (msg, frame) = decode_ext_msg(&rest[..size]).unwrap();
            replies.push((msg, frame.exts));
            rest = &rest[size..];
        }
        assert!(matches!(replies[0].0, Msg::Rattach { .. }));
        assert_eq!(replies[0].1.qid_volatility.unwrap().class, 0x40);
        assert!(matches!(replies[1].0, Msg::Rwalk { .. }));
        assert_eq!(replies[1].1.qid_volatility.unwrap().class, 0x40);
        assert!(matches!(replies[2].0, Msg::Ropen { .. }));
        assert_eq!(replies[2].1.qid_volatility.unwrap().granted_mode, 2);
        assert!(matches!(replies[3].0, Msg::Rwrite { .. }));
        let (revoke, _) = &replies[4];
        match revoke {
            Msg::TleaseRevoke { tag, qid_path, lease_gen, target_mode, .. } => {
                assert_eq!(*tag, 0x8000);
                assert_eq!(*qid_path, 2);
                assert_eq!(*lease_gen, 2);
                assert_eq!(*target_mode, 2);
            }
            other => panic!("expected revoke callback, got {other:?}"),
        }
        match &replies[5].0 {
            Msg::Rcompound { num_completed, status, result_stream, .. } => {
                assert_eq!((*num_completed, *status), (4, COMPOUND_OK));
                let mut results = result_stream.as_slice();
                let mut count = 0;
                while !results.is_empty() {
                    let (m, took) = Msg::decode(results).unwrap();
                    if count == 2 {
                        assert!(matches!(m, Msg::Rread { data, .. } if data == b"hello"));
                    }
                    count += 1;
                    results = &results[took..];
                }
                assert_eq!(count, 4);
            }
            other => panic!("expected Rcompound, got {other:?}"),
        }
        assert!(matches!(replies[6].0, Msg::Rwalk { .. }));
        assert_eq_stream_mark(&replies[7]);
        assert!(matches!(replies[8].0, Msg::Rstream { .. }));
        assert_eq!(replies[8].1.stream_prio.unwrap() & 0x3fff_ffff, 16);
        assert!(matches!(&replies[9].0, Msg::Rstream { data, .. } if data == b"stre"));
        assert_eq!(replies[9].1.stream_prio.unwrap() & 0x3fff_ffff, 12);
        assert!(matches!(replies[10].0, Msg::Rstream { .. }));
    }

    fn assert_eq_stream_mark(reply: &(Msg, Exts)) {
        assert!(matches!(reply.0, Msg::Ropen { .. }));
        let (_, credit) = crate::tlv::stream_prio_parts(reply.1.stream_prio.unwrap());
        assert!(credit > 0);
    }

    fn ras_sample_event(seq: u64) -> RasEvent {
        RasEvent {
            event_kind: crate::fcall::RasEventKind::LinkDegraded,
            severity: crate::fcall::RasSeverity::Warning,
            affected_id: 7,
            source_node_id: [0x11; 16],
            event_seq: seq,
            timestamp_ns: 0,
            eta_ns: crate::fcall::RAS_ETA_ABSENT,
            pid: crate::fcall::RAS_NO_PID,
            proc_gen: 0,
        }
    }

    #[test]
    fn ras_subscription_callback_and_ack_correlate_without_lease_mutation() {
        let mut server = Server::<Sample>::new();
        server.set_supported_features(FEAT_RAS_CALLBACKS);
        assert!(!server.ras_subscribed());
        let (reply, _) = server.handle_extended(
            Msg::TversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                feature_mask: FEAT_RAS_CALLBACKS,
            },
            &mut Sample::default(),
        );
        assert!(matches!(
            reply,
            Msg::RversionFeature { feature_mask, .. } if feature_mask == FEAT_RAS_CALLBACKS
        ));
        assert!(server.ras_subscribed());

        let event = ras_sample_event(9);
        let tag = server.push_ras_event(event).expect("subscribed server queues RAS event");
        assert_eq!(tag, 0x8000);
        let mut handler = Sample::default();
        let callbacks = server.drain_callbacks(&mut handler);
        assert_eq!(callbacks, vec![Msg::TfaultEvent { tag, event }]);

        // Correlation matches tag, kind and echoed sequence.
        let wrong_seq = RasAck { event_seq: 8, status: RasAckStatus::Accepted };
        assert_eq!(server.take_ras_ack(tag, &wrong_seq), Err("ras ack sequence mismatch"));
        let ack = RasAck { event_seq: 9, status: RasAckStatus::Accepted };
        assert_eq!(server.take_ras_ack(tag, &ack), Ok(()));
        assert_eq!(server.take_ras_ack(tag, &ack), Err("unknown callback tag"));

        // A lease callback tag cannot be acknowledged as RAS and vice versa.
        server.enqueue_revoke(2, 2);
        let revoke_tag = server
            .pending_callbacks
            .iter()
            .find_map(|(tag, kind)| (*kind == PendingServerCallback::LeaseRevoke).then_some(*tag))
            .expect("lease revoke is pending");
        let lease_cb = server.lease_gens.get(&2).copied();
        assert_eq!(
            server.take_ras_ack(revoke_tag, &RasAck { event_seq: 9, status: RasAckStatus::Accepted }),
            Err("callback kind mismatch")
        );
        assert_eq!(server.lease_gens.get(&2).copied(), lease_cb, "RAS ack never mutates lease state");

        // Without negotiation the server must not emit or accept RAS callbacks.
        let mut plain = Server::<ExtSample>::new();
        assert!(plain.push_ras_event(ras_sample_event(1)).is_none());
        let mut handler = ExtSample::new();
        handler.lease.push_ras_event(ras_sample_event(1));
        assert!(plain.drain_callbacks(&mut handler).is_empty());
        assert_eq!(
            plain.take_ras_ack(0x8000, &RasAck { event_seq: 1, status: RasAckStatus::Accepted }),
            Err("ras callback not negotiated")
        );
    }

    #[test]
    fn ras_client_state_dedups_by_epoch_source_and_sequence_without_reenqueue() {
        let mut state = RasCallbackState::new(true, 4);
        state.set_expected_source(Some([0x22; 16]));
        let mut event = ras_sample_event(5);
        event.source_node_id = [0x22; 16];

        assert_eq!(state.receive_event(0x8000, event).status, RasAckStatus::Accepted);
        assert_eq!(state.queued_len(), 1);
        let duplicate = state.receive_event(0x8001, event);
        assert_eq!(duplicate.event_seq, 5);
        assert_eq!(duplicate.status, RasAckStatus::Accepted);
        assert_eq!(state.queued_len(), 1, "duplicate is ACKed without re-enqueueing");

        let stale = state.receive_event(0x8002, RasEvent { event_seq: 4, ..event });
        assert_eq!(stale.status, RasAckStatus::Stale);
        assert_eq!(state.queued_len(), 1);

        let wrong_source = state.receive_event(0x8003, RasEvent { source_node_id: [0x23; 16], ..event });
        assert_eq!(wrong_source.status, RasAckStatus::Invalid);
        let bad_tag = state.receive_event(0x7fff, RasEvent { event_seq: 6, ..event });
        assert_eq!(bad_tag.status, RasAckStatus::Invalid);
        assert_eq!(state.queued_len(), 1);

        let next = state.receive_event(0x8004, RasEvent { event_seq: 6, ..event });
        assert_eq!(next.status, RasAckStatus::Accepted);
        assert_eq!(state.queued_len(), 2);
        assert_eq!(state.drain_queued().len(), 2);

        let mut unsubscribed = RasCallbackState::new(false, 4);
        assert_eq!(
            unsubscribed.receive_event(0x8000, event).status,
            RasAckStatus::Invalid
        );
        assert_eq!(unsubscribed.queued_len(), 0);
    }

    #[test]
    fn ras_callback_round_trip_through_serve_loop_correlates_ack() {
        let mut input = Vec::new();
        input.extend_from_slice(&classic(&Msg::TversionFeature {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
            feature_mask: FEAT_RAS_CALLBACKS,
        }));
        input.extend_from_slice(&ext(
            &Msg::RfaultAck {
                tag: 0x8000,
                ack: RasAck { event_seq: 7, status: RasAckStatus::Accepted },
            },
            &Exts::default(),
        ));
        let mut handler = ExtSample::new();
        let event = ras_sample_event(7);
        let pushed_tag = handler.lease.push_ras_event(event);
        assert_eq!(pushed_tag, 0x8000);
        let mut conn = Duplex { inbox: input, at: 0, outbox: Vec::new() };
        serve_with_features(&mut conn, &mut handler, FEAT_RAS_CALLBACKS).unwrap();
        assert_eq!(handler.ras_acked, vec![(0x8000, 7, RasAckStatus::Accepted.as_u8())]);
        assert!(handler.acked.is_empty(), "RAS ack never calls lease_acked");

        let mut rest = conn.outbox.as_slice();
        let (rv, took) = Msg::decode(rest).unwrap();
        assert!(matches!(rv, Msg::RversionFeature { .. }));
        rest = &rest[took..];
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let (callback, _) = decode_ext_msg(&rest[..size]).unwrap();
        assert_eq!(callback, Msg::TfaultEvent { tag: 0x8000, event });
    }

    #[test]
    fn ras_callbacks_are_dropped_and_unnegotiated_ack_refused() {
        let mut input = Vec::new();
        input.extend_from_slice(&classic(&Msg::TversionFeature {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
            feature_mask: FEAT_RAS_CALLBACKS,
        }));
        let mut handler = ExtSample::new();
        handler.lease.push_ras_event(ras_sample_event(1));
        let mut conn = Duplex { inbox: input, at: 0, outbox: Vec::new() };
        serve_with_features(&mut conn, &mut handler, 0).unwrap();
        let mut rest = conn.outbox.as_slice();
        let (_rv, took) = Msg::decode(rest).unwrap();
        rest = &rest[took..];
        assert!(rest.is_empty(), "unnegotiated RAS callback must not be emitted");

        let mut input = Vec::new();
        input.extend_from_slice(&classic(&Msg::TversionFeature {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
            feature_mask: 0,
        }));
        input.extend_from_slice(&ext(
            &Msg::RfaultAck {
                tag: 0x8000,
                ack: RasAck { event_seq: 1, status: RasAckStatus::Accepted },
            },
            &Exts::default(),
        ));
        let mut conn = Duplex { inbox: input, at: 0, outbox: Vec::new() };
        let err = serve_with_features(&mut conn, &mut ExtSample::new(), FEAT_RAS_CALLBACKS)
            .unwrap_err();
        assert_eq!(err.to_string(), "ras callback not negotiated");
    }

    #[test]
    fn compound_open_inherits_outer_obinary_format_and_ascii_default() {
        let mut server = Server::<Sample>::new();
        let mut handler = Sample::default();
        let (reply, _) = server.handle_extended(
            Msg::Tversion {
                tag: NOTAG,
                msize: 8216,
                version: VERSION_EXTENDED.to_vec(),
            },
            &mut handler,
        );
        assert!(matches!(reply, Msg::Rversion { .. }));
        let _ = server.handle_extended(attach(0, 1), &mut handler);
        let mut walk = Vec::new();
        walk.extend_from_slice(&classic(&Msg::Twalk {
            tag: 10,
            fid: 0,
            newfid: FID_CURRENT,
            wname: vec![b"ok".to_vec()],
        }));
        walk.extend_from_slice(&classic(&Msg::Topen {
            tag: 11,
            fid: FID_CURRENT,
            mode: OREAD,
        }));
        let obinary = Exts { obinary: true, ..Exts::default() };
        let (completed, status, _, _) =
            server.handle_compound(2, &walk, &mut handler, &obinary);
        assert_eq!((completed, status), (2, COMPOUND_OK));
        assert_eq!(server.open_format(FID_CURRENT), Some(OpenFormat::Binary));
        server.handle_extended(Msg::Tclunk { tag: 12, fid: FID_CURRENT }, &mut handler);

        let mut walk = Vec::new();
        walk.extend_from_slice(&classic(&Msg::Twalk {
            tag: 14,
            fid: 0,
            newfid: FID_CURRENT,
            wname: vec![b"ok".to_vec()],
        }));
        walk.extend_from_slice(&classic(&Msg::Topen {
            tag: 15,
            fid: FID_CURRENT,
            mode: OREAD,
        }));
        let (completed, status, _, _) =
            server.handle_compound(2, &walk, &mut handler, &Exts::default());
        assert_eq!((completed, status), (2, COMPOUND_OK));
        assert_eq!(server.open_format(FID_CURRENT), Some(OpenFormat::Ascii));
    }

    #[test]
    fn obinary_is_stored_per_open_and_binary_status_codec_is_versioned() {
        let mut server = Server::<Sample>::new();
        let mut handler = Sample::default();
        let (reply, _) = server.handle_extended(
            Msg::Tversion {
                tag: NOTAG,
                msize: 8216,
                version: VERSION_EXTENDED.to_vec(),
            },
            &mut handler,
        );
        assert!(matches!(reply, Msg::Rversion { .. }));
        assert!(server.handle_extended(attach(0, 1), &mut handler).0 == Msg::Rattach { tag: 1, qid: root() });
        assert_eq!(
            server.handle_extended(
                Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ok".to_vec()] },
                &mut handler,
            )
            .0,
            Msg::Rwalk { tag: 2, wqid: vec![file2()] }
        );
        let obinary = Exts { obinary: true, ..Exts::default() };
        let (reply, reply_exts) = server.step_ext(
            &mut handler,
            Msg::Topen { tag: 3, fid: 1, mode: OREAD },
            &obinary,
        );
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert!(reply_exts.obinary);
        assert_eq!(server.open_format(1), Some(OpenFormat::Binary));

        // A failed open leaves the previous format untouched, and an open
        // without the marker selects the unchanged ASCII default.
        let (reply, reply_exts) = server.step_ext(
            &mut handler,
            Msg::Topen { tag: 4, fid: 1, mode: OREAD },
            &Exts::default(),
        );
        assert!(matches!(reply, Msg::Rerror { .. }));
        assert!(!reply_exts.obinary);
        assert_eq!(server.open_format(1), Some(OpenFormat::Binary));
        server.handle_extended(Msg::Tclunk { tag: 5, fid: 1 }, &mut handler);
        server.handle_extended(
            Msg::Twalk { tag: 6, fid: 0, newfid: 2, wname: vec![b"ok".to_vec()] },
            &mut handler,
        );
        let (reply, reply_exts) =
            server.step_ext(&mut handler, Msg::Topen { tag: 7, fid: 2, mode: OREAD }, &Exts::default());
        assert!(matches!(reply, Msg::Ropen { .. }));
        assert!(!reply_exts.obinary);
        assert_eq!(server.open_format(2), Some(OpenFormat::Ascii));

        let status = BinaryProcStatus {
            pid: 42,
            proc_gen: 7,
            basepri: 3,
            pri: 5,
            name: b"proc".to_vec(),
            user: b"glenda".to_vec(),
            state: b"Running".to_vec(),
        };
        let bytes = status.encode().unwrap();
        assert_eq!(&bytes[0..8], b"R9PSTAT1");
        assert_eq!(u16::from_le_bytes([bytes[8], bytes[9]]), BINARY_STATUS_VERSION);
        assert_eq!(BinaryProcStatus::decode(&bytes), Ok(status));
        assert_eq!(BinaryProcStatus::decode(&bytes[..bytes.len() - 1]), Err("status: length mismatch"));
        let mut trailing = bytes.clone();
        trailing.push(0);
        let trailing_len = trailing.len() as u32;
        trailing[12..16].copy_from_slice(&trailing_len.to_le_bytes());
        assert_eq!(BinaryProcStatus::decode(&trailing), Err("status: field lengths disagree with body"));
        let mut wrong_version = bytes.clone();
        wrong_version[8..10].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(BinaryProcStatus::decode(&wrong_version), Err("status: unsupported version"));
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert_eq!(BinaryProcStatus::decode(&bad_magic), Err("status: bad magic"));
        let mut reserved = bytes.clone();
        reserved[10] = 1;
        assert_eq!(BinaryProcStatus::decode(&reserved), Err("status: nonzero reserved field"));
        assert_eq!(BinaryProcStatus::decode(&bytes[..10]), Err("status: truncated header"));
    }

}

#[cfg(test)]
mod p5a_fenced_sync_tests {
    use super::*;
    use crate::ext::{decode_ext_msg, encode_ext_frame, encode_ext_msg};
    use crate::fcall::{
        FEAT_BURST_FENCED_WRITES, LeaseAckStatus, Msg, NOFID, NOTAG, TSYNC, VERSION_EXTENDED,
        validate_lease_ack_status,
    };
    use crate::tlv::LeaseFence;
    use std::io::{self, Read, Write};

    #[derive(Default)]
    struct MemConn {
        inbox: Vec<u8>,
        at: usize,
        outbox: Vec<u8>,
    }

    impl Read for MemConn {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = buf.len().min(self.inbox.len() - self.at);
            buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
            self.at += n;
            Ok(n)
        }
    }

    impl Write for MemConn {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.outbox.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    struct P5A {
        client: Option<u32>,
        generation: Option<u64>,
        owner: Option<u32>,
        sync_error: Option<String>,
        sync_calls: Vec<(u32, u64)>,
        writes: Vec<(i64, Vec<u8>)>,
        stream_writes: Vec<Vec<u8>>,
        acked: Vec<(u64, u64, u8)>,
    }

    impl P5A {
        fn new(client: u32, generation: u64) -> Self {
            Self {
                client: Some(client),
                generation: Some(generation),
                owner: Some(client),
                sync_error: None,
                sync_calls: Vec::new(),
                writes: Vec::new(),
                stream_writes: Vec::new(),
                acked: Vec::new(),
            }
        }
    }

    impl Handler for P5A {
        type Aux = ();

        fn attach(&mut self, fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> Result<Qid> {
            fid.qid = Qid::new(Qid::QTDIR, 0, 1);
            Ok(fid.qid)
        }

        fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> Result<Qid> {
            if name == b"leased" {
                fid.qid = Qid::new(Qid::QTFILE, 0, 2);
                Ok(fid.qid)
            } else {
                Err("file does not exist".into())
            }
        }

        fn read(&mut self, _fid: &mut Fid<()>, _off: i64, _buf: &mut [u8]) -> Result<usize> {
            Ok(0)
        }

        fn write(&mut self, _fid: &mut Fid<()>, offset: i64, data: &[u8]) -> Result<u32> {
            self.writes.push((offset, data.to_vec()));
            Ok(data.len() as u32)
        }

        fn volatility(&self, fid: &Fid<()>) -> VolatilityClass {
            if fid.qid.path == 2 { VolatilityClass::Leased } else { VolatilityClass::Immutable }
        }

        fn authenticated_client_id(&self) -> Option<u32> {
            self.client
        }

        fn lease_generation(&self, fid: &Fid<()>) -> Option<u64> {
            if fid.qid.path == 2 { self.generation } else { None }
        }

        fn lease_owner(&self, fid: &Fid<()>) -> Option<u32> {
            if fid.qid.path == 2 { self.owner } else { None }
        }

        fn sync(&mut self, fid: &mut Fid<()>, lease_generation: u64) -> Result<()> {
            self.sync_calls.push((fid.number, lease_generation));
            match &self.sync_error {
                Some(words) => Err(words.clone()),
                None => Ok(()),
            }
        }

        fn stream_open(
            &mut self,
            _fid: &mut Fid<()>,
            _id: u32,
            _flags: u16,
            _off: u64,
        ) -> Result<u32> {
            Ok(64)
        }

        fn stream_write(
            &mut self,
            _fid: &mut Fid<()>,
            _id: u32,
            _off: u64,
            data: &[u8],
            _deadline: Option<u64>,
        ) -> Result<u32> {
            self.stream_writes.push(data.to_vec());
            Ok(data.len() as u32)
        }

        fn lease_acked(&mut self, qid_path: u64, lease_gen: u64, client_status: u8) {
            self.acked.push((qid_path, lease_gen, client_status));
        }
    }

    struct NoSync;

    impl Handler for NoSync {
        type Aux = ();

        fn attach(&mut self, fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> Result<Qid> {
            fid.qid = Qid::new(Qid::QTDIR, 0, 1);
            Ok(fid.qid)
        }

        fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> Result<Qid> {
            if name == b"leased" {
                fid.qid = Qid::new(Qid::QTFILE, 0, 2);
                Ok(fid.qid)
            } else {
                Err("file does not exist".into())
            }
        }

        fn read(&mut self, _fid: &mut Fid<()>, _off: i64, _buf: &mut [u8]) -> Result<usize> {
            Ok(0)
        }

        fn write(&mut self, _fid: &mut Fid<()>, _off: i64, data: &[u8]) -> Result<u32> {
            Ok(data.len() as u32)
        }
    }

    fn negotiate(server: &mut Server<P5A>, handler: &mut P5A, mask: u32) -> Msg {
        server.set_supported_features(mask);
        let (reply, _) = server.handle_extended_with_handle(
            Msg::TversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                feature_mask: mask,
            },
            [0u8; 8],
            handler,
        );
        reply
    }

    fn attach_open_leased(server: &mut Server<P5A>, handler: &mut P5A) {
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            [0u8; 8],
            handler,
        );
        assert!(matches!(reply, Msg::Rattach { .. }), "{reply:?}");
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"leased".to_vec()] },
            [0u8; 8],
            handler,
        );
        assert!(matches!(reply, Msg::Rwalk { .. }), "{reply:?}");
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Topen { tag: 3, fid: 2, mode: OWRITE },
            [0u8; 8],
            handler,
        );
        assert!(matches!(reply, Msg::Ropen { .. }), "{reply:?}");
    }

    fn fence_exts(client_id: u32, lease_generation: u64) -> Exts {
        Exts {
            lease_fence: Some(LeaseFence { client_id, lease_generation }),
            ..Exts::default()
        }
    }

    fn rerror(tag: u16, words: &str) -> Msg {
        Msg::Rerror { tag, ename: words.as_bytes().to_vec() }
    }

    #[test]
    fn tsync_is_feature_gated_validates_generation_and_propagates_sync_errors() {
        assert_eq!(validate_lease_ack_status(0), Ok(LeaseAckStatus::Accepted));
        assert!(validate_lease_ack_status(1).is_err());

        let mut unnegotiated = Server::<P5A>::new();
        let mut handler = P5A::new(7, 5);
        let (reply, _) = unnegotiated.handle_extended_with_handle(
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            [0u8; 8],
            &mut handler,
        );
        assert!(matches!(reply, Msg::Rattach { .. }));
        let (reply, _) = unnegotiated.handle_extended_with_handle(
            Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"leased".to_vec()] },
            [0u8; 8],
            &mut handler,
        );
        assert!(matches!(reply, Msg::Rwalk { .. }));
        let handle = 2u64.to_le_bytes();
        let (reply, _) = unnegotiated.handle_extended_with_handle(
            Msg::Tsync { tag: 9, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(9, "tsync/rsync requires FEAT_BURST_FENCED_WRITES"));
        assert!(handler.sync_calls.is_empty());

        let mut server = Server::<P5A>::new();
        let mut handler = P5A::new(7, 5);
        let reply = negotiate(&mut server, &mut handler, FEAT_BURST_FENCED_WRITES);
        assert!(matches!(
            reply,
            Msg::RversionFeature { feature_mask, .. } if feature_mask == FEAT_BURST_FENCED_WRITES
        ));
        attach_open_leased(&mut server, &mut handler);

        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 9, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, Msg::Rsync { tag: 9 });
        assert_eq!(handler.sync_calls, vec![(2, 5)]);

        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 10, lease_generation: 4 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(10, "stale lease generation"));
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 11, lease_generation: 6 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(11, "invalid lease generation"));
        handler.owner = Some(8);
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 12, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(12, "permission denied"));
        handler.owner = Some(7);
        handler.client = Some(6);
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 13, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(13, "permission denied"));
        handler.client = None;
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 14, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(14, "permission denied"));
        assert_eq!(handler.sync_calls, vec![(2, 5)]);

        handler.client = Some(7);
        handler.sync_error = Some("disk full".into());
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 15, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(15, "disk full"));
        assert_eq!(handler.sync_calls, vec![(2, 5), (2, 5)]);
        assert!(server.fids.contains_key(&2), "a failed sync keeps the fid open");
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 16, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, rerror(16, "disk full"), "the failure stays sticky until cleared");
        handler.sync_error = None;
        let (reply, _) = server.handle_extended_with_handle(
            Msg::Tsync { tag: 17, lease_generation: 5 },
            handle,
            &mut handler,
        );
        assert_eq!(reply, Msg::Rsync { tag: 17 });

        let mut plain = Server::<NoSync>::new();
        plain.set_supported_features(FEAT_BURST_FENCED_WRITES);
        let mut no_sync = NoSync;
        let (reply, _) = plain.handle_extended_with_handle(
            Msg::TversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                feature_mask: FEAT_BURST_FENCED_WRITES,
            },
            [0u8; 8],
            &mut no_sync,
        );
        assert!(matches!(reply, Msg::RversionFeature { .. }));
        let (reply, _) = plain.handle_extended_with_handle(
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            [0u8; 8],
            &mut no_sync,
        );
        assert!(matches!(reply, Msg::Rattach { .. }));
        let (reply, _) = plain.handle_extended_with_handle(
            Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"leased".to_vec()] },
            [0u8; 8],
            &mut no_sync,
        );
        assert!(matches!(reply, Msg::Rwalk { .. }));
        let (reply, _) = plain.handle_extended_with_handle(
            Msg::Tsync { tag: 18, lease_generation: 0 },
            2u64.to_le_bytes(),
            &mut no_sync,
        );
        assert_eq!(reply, rerror(18, "sync unsupported"));
    }

    #[test]
    fn fenced_writes_and_stream_batches_validate_client_generation_and_owner() {
        let mut server = Server::<P5A>::new();
        let mut handler = P5A::new(7, 5);
        let reply = negotiate(&mut server, &mut handler, FEAT_BURST_FENCED_WRITES);
        assert!(matches!(reply, Msg::RversionFeature { .. }));
        attach_open_leased(&mut server, &mut handler);

        let write = |server: &mut Server<P5A>, handler: &mut P5A, tag: u16, exts: &Exts| {
            server
                .step_ext(
                    handler,
                    Msg::Twrite { tag, fid: 2, offset: 0, data: b"abc".to_vec() },
                    exts,
                )
                .0
        };
        assert_eq!(
            write(&mut server, &mut handler, 20, &fence_exts(7, 5)),
            Msg::Rwrite { tag: 20, count: 3 }
        );
        assert_eq!(handler.writes, vec![(0, b"abc".to_vec())]);
        assert_eq!(
            write(&mut server, &mut handler, 21, &fence_exts(7, 4)),
            rerror(21, "stale lease generation")
        );
        assert_eq!(
            write(&mut server, &mut handler, 22, &fence_exts(7, 6)),
            rerror(22, "invalid lease generation")
        );
        assert_eq!(
            write(&mut server, &mut handler, 23, &fence_exts(8, 5)),
            rerror(23, "permission denied")
        );
        assert_eq!(handler.writes.len(), 1);
        handler.owner = Some(8);
        assert_eq!(
            write(&mut server, &mut handler, 24, &fence_exts(7, 5)),
            rerror(24, "permission denied")
        );
        handler.owner = Some(7);
        handler.client = None;
        assert_eq!(
            write(&mut server, &mut handler, 25, &fence_exts(7, 5)),
            rerror(25, "permission denied")
        );
        assert_eq!(handler.writes.len(), 1);

        let mut unnegotiated = Server::<P5A>::new();
        let mut plain_handler = P5A::new(7, 5);
        let reply = negotiate(&mut unnegotiated, &mut plain_handler, 0);
        assert!(matches!(reply, Msg::RversionFeature { .. }));
        attach_open_leased(&mut unnegotiated, &mut plain_handler);
        assert_eq!(
            write(&mut unnegotiated, &mut plain_handler, 26, &fence_exts(7, 5)),
            rerror(26, "EXT_LEASE_FENCE requires FEAT_BURST_FENCED_WRITES")
        );
        assert!(plain_handler.writes.is_empty());

        let mut server = Server::<P5A>::new();
        let mut handler = P5A::new(7, 5);
        let reply = negotiate(&mut server, &mut handler, FEAT_BURST_FENCED_WRITES);
        assert!(matches!(reply, Msg::RversionFeature { .. }));
        attach_open_leased(&mut server, &mut handler);
        let handle = 2u64.to_le_bytes();
        let (reply, _) = server.step_ext(
            &mut handler,
            Msg::Tstream {
                tag: 30,
                fid_handle: handle,
                stream_id: 9,
                offset: 0,
                count: 0,
                flags: STREAM_OPEN_WRITE,
                data: Vec::new(),
            },
            &Exts::default(),
        );
        assert!(matches!(reply, Msg::Rstream { .. }), "{reply:?}");
        let data = Msg::Tstream {
            tag: 31,
            fid_handle: handle,
            stream_id: 9,
            offset: 0,
            count: 4,
            flags: STREAM_OPEN_WRITE | STREAM_DATA,
            data: b"abcd".to_vec(),
        };
        let (reply, _) = server.step_ext(&mut handler, data.clone(), &fence_exts(7, 4));
        assert_eq!(reply, rerror(31, "stale lease generation"));
        assert!(handler.stream_writes.is_empty());
        let (reply, _) = server.step_ext(&mut handler, data, &fence_exts(7, 5));
        assert!(matches!(reply, Msg::Rstream { .. }), "{reply:?}");
        assert_eq!(handler.stream_writes, vec![b"abcd".to_vec()]);
    }

    #[test]
    fn rlease_ack_status_is_checked_without_breaking_p3_lease_tracking() {
        let classic = |msg: &Msg| msg.to_vec().unwrap();
        let version = Msg::Tversion {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
        };

        let mut input = classic(&version);
        input.extend_from_slice(
            &encode_ext_msg(
                &Msg::RleaseAck { tag: 0x8000, qid_path: 2, lease_gen: 2, client_status: 1 },
                &Exts::default(),
            )
            .unwrap(),
        );
        let mut conn = MemConn { inbox: input, at: 0, outbox: Vec::new() };
        let mut handler = P5A::new(7, 5);
        let err = serve(&mut conn, &mut handler).unwrap_err();
        assert_eq!(err.to_string(), "lease: invalid client status");
        assert!(handler.acked.is_empty());

        let mut input = classic(&version);
        input.extend_from_slice(
            &encode_ext_msg(
                &Msg::RleaseAck { tag: 0x8000, qid_path: 2, lease_gen: 2, client_status: 0 },
                &Exts::default(),
            )
            .unwrap(),
        );
        let mut conn = MemConn { inbox: input, at: 0, outbox: Vec::new() };
        let mut handler = P5A::new(7, 5);
        serve(&mut conn, &mut handler).unwrap();
        assert_eq!(handler.acked, vec![(2, 2, 0)]);
    }

    #[test]
    fn tsync_round_trips_through_the_serve_loop_with_the_frame_fid_handle() {
        let mut input = Msg::TversionFeature {
            tag: NOTAG,
            msize: 8192,
            version: VERSION_EXTENDED.to_vec(),
            feature_mask: FEAT_BURST_FENCED_WRITES,
        }
        .to_vec()
        .unwrap();
        for msg in [
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"leased".to_vec()] },
            Msg::Topen { tag: 3, fid: 2, mode: OWRITE },
        ] {
            input.extend_from_slice(&encode_ext_msg(&msg, &Exts::default()).unwrap());
        }
        input.extend_from_slice(
            &encode_ext_frame(
                TSYNC,
                42,
                2u64.to_le_bytes(),
                0,
                0,
                &Exts::default(),
                &5u64.to_le_bytes(),
            )
            .unwrap(),
        );
        let mut conn = MemConn { inbox: input, at: 0, outbox: Vec::new() };
        let mut handler = P5A::new(7, 5);
        serve_with_features(&mut conn, &mut handler, FEAT_BURST_FENCED_WRITES).unwrap();
        assert_eq!(handler.sync_calls, vec![(2, 5)]);

        let mut rest = conn.outbox.as_slice();
        let (version, took) = Msg::decode(rest).unwrap();
        assert!(matches!(version, Msg::RversionFeature { .. }));
        rest = &rest[took..];
        let mut replies = Vec::new();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            let (reply, frame) = decode_ext_msg(&rest[..size]).unwrap();
            assert_eq!(frame.tag, reply.tag());
            replies.push(reply);
            rest = &rest[size..];
        }
        assert_eq!(replies.last(), Some(&Msg::Rsync { tag: 42 }));
    }
}

#[cfg(test)]
mod operation_id_tests {
    use super::*;
    use crate::fcall::{
        FEAT_OPERATION_ID, Msg, NOFID, NOTAG, Qid, VERSION_EXTENDED,
    };
    use crate::journal::{OperationKey, ReconcileOutcome};
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct OpFs {
        opens: BTreeMap<OperationKey, Vec<u8>>,
        writes: BTreeMap<OperationKey, Vec<u8>>,
        open_calls: usize,
        write_calls: usize,
    }

    impl Handler for OpFs {
        type Aux = ();
        fn attach(&mut self, fid: &mut Fid<()>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
            fid.qid = Qid::new(Qid::QTDIR, 0, 1);
            Ok(fid.qid)
        }
        fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> Result<Qid> {
            if name == b"hello" {
                fid.qid = Qid::new(Qid::QTFILE, 0, 2);
                Ok(fid.qid)
            } else {
                Err("file does not exist".into())
            }
        }
        fn open(&mut self, fid: &mut Fid<()>, _mode: u8) -> Result<(Qid, u32)> {
            self.open_calls += 1;
            Ok((fid.qid, 0))
        }
        fn write(&mut self, _fid: &mut Fid<()>, _offset: i64, data: &[u8]) -> Result<u32> {
            self.write_calls += 1;
            Ok(data.len() as u32)
        }
        fn read(&mut self, _fid: &mut Fid<()>, _offset: i64, _buf: &mut [u8]) -> Result<usize> {
            Ok(0)
        }
        fn operation_idempotent(&self) -> bool {
            true
        }
        fn begin_operation(
            &mut self,
            _key: &OperationKey,
            _backend_token: [u8; 16],
            _canonical: &[u8],
        ) -> Result<()> {
            Ok(())
        }
        fn finish_operation(
            &mut self,
            key: &OperationKey,
            reply_type: u8,
            semantic_reply: &[u8],
        ) -> Result<()> {
            let mut semantic = Vec::with_capacity(1 + semantic_reply.len());
            semantic.push(reply_type);
            semantic.extend_from_slice(semantic_reply);
            if reply_type == 113 {
                self.opens.insert(*key, semantic);
            } else {
                self.writes.insert(*key, semantic);
            }
            Ok(())
        }
        fn reconcile_operation(&mut self, key: &OperationKey) -> ReconcileOutcome {
            if let Some(reply) = self.opens.get(key).or_else(|| self.writes.get(key)) {
                ReconcileOutcome::Applied(reply.clone())
            } else {
                ReconcileOutcome::NotApplied
            }
        }
    }

    fn attached() -> (Server<OpFs>, OpFs) {
        let mut server = Server::new();
        server.set_supported_features(FEAT_OPERATION_ID);
        let mut handler = OpFs::default();
        let (rv, _) = server.step_ext(
            &mut handler,
            Msg::TversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                feature_mask: FEAT_OPERATION_ID,
            },
            &Exts::default(),
        );
        assert!(matches!(rv, Msg::RversionFeature { feature_mask, .. } if feature_mask == FEAT_OPERATION_ID));
        let (ra, _) = server.step_ext(
            &mut handler,
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            &Exts::default(),
        );
        assert!(matches!(ra, Msg::Rattach { .. }));
        let (rw, _) = server.step_ext(
            &mut handler,
            Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"hello".to_vec()] },
            &Exts::default(),
        );
        assert!(matches!(rw, Msg::Rwalk { .. }));
        (server, handler)
    }

    #[test]
    fn userland_operation_ids_require_replay_conflict_and_converge() {
        let (mut server, mut handler) = attached();
        let op = [0x41u8; 16];
        let (missing, _) = server.step_ext(
            &mut handler,
            Msg::Topen { tag: 3, fid: 2, mode: OWRITE },
            &Exts::default(),
        );
        assert_eq!(missing, Msg::Rerror { tag: 3, ename: b"operation id required".to_vec() });
        assert_eq!(handler.open_calls, 0);

        let ext = Exts { operation_id: Some(op), ..Exts::default() };
        let (opened, _) = server.step_ext(
            &mut handler,
            Msg::Topen { tag: 4, fid: 2, mode: OWRITE },
            &ext,
        );
        assert!(matches!(opened, Msg::Ropen { .. }), "open: {opened:?}");
        assert_eq!(handler.open_calls, 1);
        // Same ID, new tag: semantic replay, no handler call.
        let (replayed, _) = server.step_ext(
            &mut handler,
            Msg::Topen { tag: 5, fid: 2, mode: OWRITE },
            &ext,
        );
        assert!(matches!(replayed, Msg::Ropen { tag: 5, .. }), "replay: {replayed:?}");
        assert_eq!(handler.open_calls, 1);
        let (conflict, _) = server.step_ext(
            &mut handler,
            Msg::Topen { tag: 6, fid: 2, mode: OREAD },
            &ext,
        );
        assert_eq!(conflict, Msg::Rerror { tag: 6, ename: b"operation id conflict".to_vec() });

        let write_op = [0x42u8; 16];
        let write_ext = Exts { operation_id: Some(write_op), ..Exts::default() };
        for tag in [7, 8] {
            let (reply, _) = server.step_ext(
                &mut handler,
                Msg::Twrite { tag, fid: 2, offset: 0, data: b"once".to_vec() },
                &write_ext,
            );
            assert_eq!(reply, Msg::Rwrite { tag, count: 4 });
        }
        assert_eq!(handler.write_calls, 1, "replayed write must not call handler again");

        // Recognized operation ID without negotiated feature refuses.
        let mut old = Server::<OpFs>::new();
        let mut old_handler = OpFs::default();
        let (rv, _) = old.step_ext(
            &mut old_handler,
            Msg::TversionFeature {
                tag: NOTAG,
                msize: 8192,
                version: VERSION_EXTENDED.to_vec(),
                feature_mask: 0,
            },
            &Exts::default(),
        );
        assert!(matches!(rv, Msg::RversionFeature { feature_mask: 0, .. }));
        let (ra, _) = old.step_ext(
            &mut old_handler,
            Msg::Tattach {
                tag: 1,
                fid: 1,
                afid: NOFID,
                uname: b"glenda".to_vec(),
                aname: Vec::new(),
            },
            &Exts::default(),
        );
        assert!(matches!(ra, Msg::Rattach { .. }));
        let (old_reply, _) = old.step_ext(
            &mut old_handler,
            Msg::Topen { tag: 9, fid: 1, mode: OREAD },
            &ext,
        );
        assert_eq!(
            old_reply,
            Msg::Rerror { tag: 9, ename: b"operation id unsupported".to_vec() }
        );
    }
}
