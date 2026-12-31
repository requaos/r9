//! Factotum RPC and `ctl` command handlers (`factotum/rpc.c` and `log.c`).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

// Shared with meshsession and the in-process login driver.
pub use r9_identity_transport as segments;
use segments::{Body, Kind, Part, Parts};

use r9_cmdlib::quote;

use crate::attr::{AttrKind, AttrList};
use crate::cap;
use crate::env::Env;
use crate::keyring::{FindKeyResult, KeyQuery, KeyRing, zeroize_bytes};
use crate::proto::{
    E_TOOLARGE, ProtoKind, ProtoState, proto_init, proto_read, proto_write, with_proto_prefix,
};
use crate::wire::AuthInfo;

/// Maximum single write to `/mnt/factotum/rpc` (`Maxrpc`, `dat.h:17`).
pub const MAX_RPC: usize = segments::MAX_RPC;

/// Minimum read size on `/mnt/factotum/rpc` (`rpc.c:248`).
pub const MIN_RPC_READ: usize = 64;

/// Maximum buffered log lines (`Logbuf.msg[128]`, `dat.h:110`).
const LOG_RING_CAP: usize = 128;

/// Common + protocol-specific phase (`dat.h:20-22`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Notstarted,
    Broken,
    Established,
    Proto(u8),
}

/// Result of a protocol `init`/`read`/`write` step (`dat.h:25-31`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RpcOutcome {
    Ok,
    OkBytes(usize),
    Failure,
    NeedKey,
    Toosmall(usize),
    Phase(String),
    Confirm,
}

impl RpcOutcome {
    pub fn bytes_len(&self) -> usize {
        match self {
            Self::OkBytes(n) => *n,
            _ => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RpcVerb {
    Unknown,
    Segmented,
    Authinfo,
    LocalNode,
    Read,
    Start,
    Write,
    Attr,
}

impl RpcVerb {
    fn classify(verb: &[u8]) -> Self {
        match verb {
            b"authinfo" => Self::Authinfo,
            b"localnode" => Self::LocalNode,
            b"read" => Self::Read,
            b"start" => Self::Start,
            b"write" => Self::Write,
            b"attr" => Self::Attr,
            _ => Self::Unknown,
        }
    }
}

/// Bounded ring of log lines served on `/mnt/factotum/log` (`factotum/log.c`).
#[derive(Debug, Default)]
pub struct LogBuf {
    lines: VecDeque<String>,
}

impl LogBuf {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, msg: String) {
        if self.lines.len() >= LOG_RING_CAP {
            self.lines.pop_front();
        }
        self.lines.push_back(msg);
    }

    /// Pop one log line formatted into `out`, matching `log.c:16-39`.
    /// Returns `Ok(0)` when the buffer is empty (non-blocking).
    pub fn read_one(&mut self, out: &mut [u8]) -> Result<usize, String> {
        let Some(msg) = self.lines.pop_front() else {
            return Ok(0);
        };
        if out.len() < 5 {
            self.lines.push_front(msg);
            return Err("factotum: read request count too short".to_string());
        }
        let bytes = msg.as_bytes();
        if out.len() < bytes.len() + 2 {
            let mut n = out.len() - 5;
            while n > 0 {
                n -= 1;
                if (bytes[n] & 0xC0) != 0x80 {
                    break;
                }
            }
            out[..n].copy_from_slice(&bytes[..n]);
            out[n..n + 4].copy_from_slice(b"...\n");
            Ok(n + 4)
        } else {
            out[..bytes.len()].copy_from_slice(bytes);
            out[bytes.len()] = b'\n';
            Ok(bytes.len() + 1)
        }
    }
}

/// Shared mutable server state threaded through protocol and RPC operations.
pub struct CoreCtx<'a, E: Env> {
    pub ring: &'a mut KeyRing,
    pub owner: &'a str,
    pub askforkeys: bool,
    pub sflag: bool,
    /// `factotum -L`: the p9sk1/p9any ticket line may run.
    pub legacy: bool,
    pub debug: &'a mut bool,
    pub seqnum: &'a mut u32,
    pub log: &'a mut LogBuf,
    pub last_err: &'a mut String,
    pub env: &'a mut E,
    pub vault: &'a mut Option<crate::vault::VaultSession>,
}

impl<E: Env> CoreCtx<'_, E> {
    pub fn flog(&mut self, msg: String) {
        if *self.debug {
            self.env.debug_log(&msg);
        }
        self.log.push(msg);
    }

    pub fn log_start(&mut self, attr: &AttrList, fss: &FsState, ret: &RpcOutcome) {
        if !*self.debug {
            return;
        }
        let pre = format!(
            "{}: start {} yields phase {}",
            fss.seqnum,
            attr.fmt_attrs(),
            fss.phase_name(fss.phase)
        );
        self.log_outcome(&pre, fss, ret);
    }

    pub fn log_rdwr(
        &mut self,
        fss: &FsState,
        rdwr: &str,
        n: usize,
        ophase: Phase,
        ret: &RpcOutcome,
    ) {
        if !*self.debug {
            return;
        }
        let pre = format!(
            "{}: {} {} in phase {} yields phase {}",
            fss.seqnum,
            rdwr,
            n,
            fss.phase_name(ophase),
            fss.phase_name(fss.phase)
        );
        self.log_outcome(&pre, fss, ret);
    }

    fn log_outcome(&mut self, pre: &str, fss: &FsState, ret: &RpcOutcome) {
        let line = match ret {
            RpcOutcome::Ok | RpcOutcome::OkBytes(_) => format!("{pre}: ok"),
            RpcOutcome::Failure => format!("{pre}: failure {}", fss.err),
            RpcOutcome::NeedKey => format!("{pre}: needkey {}", fss.keyinfo),
            RpcOutcome::Toosmall(n) => format!("{pre}: toosmall {n}"),
            RpcOutcome::Phase(msg) => format!("{pre}: phase: {msg}"),
            RpcOutcome::Confirm => format!("{pre}: waiting for confirm"),
        };
        self.flog(line);
    }
}

/// Explicit protocol installation. Only a verifier may supply a successful
/// result. The callback runs once, after the complete peer message arrives.
pub type SegmentStart<E> =
    fn(&mut CoreCtx<'_, E>, &str, SegmentRole, &str) -> Result<Protocol, String>;
pub type SegmentNode<E> =
    fn(&mut CoreCtx<'_, E>, &str, &str) -> Result<[u8; 16], String>;
pub type ClientFinish = Box<dyn FnOnce(&[u8]) -> Result<Vec<u8>, String> + Send>;
pub type ServerFinish = Box<dyn FnOnce(&[u8]) -> Result<(Vec<u8>, Vec<u8>), String> + Send>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentRole {
    Client,
    Server,
}

pub enum Protocol {
    Client { msg1: Vec<u8>, finish: ClientFinish },
    Server(ServerFinish),
}

struct Transfer {
    deadline: Instant,
    input: Parts,
    protocol: Option<Protocol>,
    output: VecDeque<Body>,
    sent: usize,
}

impl core::fmt::Debug for Transfer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Transfer(..)")
    }
}

impl Transfer {
    fn start<E: Env>(
        ctx: &mut CoreCtx<'_, E>,
        user: &str,
        request: &[u8],
        start: Option<SegmentStart<E>>,
    ) -> Result<Self, String> {
        let deadline = Instant::now() + Duration::from_secs(60);
        let line = std::str::from_utf8(request).map_err(|_| "invalid start")?;
        let args = line.strip_prefix("start proto=noise_ik role=").ok_or("expected start")?;
        let (role, params) = args.split_once(' ').ok_or("missing start parameters")?;
        let role = match role {
            "client" => SegmentRole::Client,
            "server" => SegmentRole::Server,
            _ => return Err("invalid start role".into()),
        };
        if params.bytes().any(|b| b.is_ascii_control()) {
            return Err("invalid start parameters".into());
        }
        if !params.starts_with("profile=") {
            return Err("noise_ik requires profile=<name>".into());
        }
        let mut protocol = start.ok_or("segmented noise_ik unavailable")?(ctx, user, role, params)?;
        let mut output = VecDeque::new();
        let kind = match (&mut protocol, role) {
            (Protocol::Client { msg1, .. }, SegmentRole::Client) => {
                output.push_back(Body::new(Kind::Msg1, std::mem::take(msg1))?);
                Kind::Msg2
            }
            (Protocol::Server(_), SegmentRole::Server) => Kind::Msg1,
            _ => return Err("wrong start role".into()),
        };
        Ok(Self {
            deadline,
            input: Parts::new(Part::Request, kind),
            protocol: Some(protocol),
            output,
            sent: 0,
        })
    }

    fn step(&mut self, request: &[u8], out: &mut [u8]) -> Result<usize, String> {
        if Instant::now() >= self.deadline {
            return Err("segmented RPC expired".into());
        }
        if let Some(body) = self.output.front() {
            if request != b"read" {
                return Err("expected segmented read".into());
            }
            let (size, n) = Part::Reply.encode(body, self.sent, out)?;
            self.sent += n;
            if self.sent == body.len() {
                self.sent = 0;
                self.output.pop_front();
            }
            return Ok(size);
        }
        if let Some(peer) = self.input.push(request)? {
            match self.protocol.take().ok_or("closed segmented RPC")? {
                Protocol::Client { finish, .. } => {
                    self.output.push_back(Body::new(Kind::ClientDone, finish(&peer)?)?);
                }
                Protocol::Server(finish) => {
                    let (msg2, done) = finish(&peer)?;
                    let done = Body::new(Kind::ServerDone, done)?;
                    self.output.push_back(Body::new(Kind::Msg2, msg2)?);
                    self.output.push_back(done);
                }
            }
        }
        out[..2].copy_from_slice(b"ok");
        Ok(2)
    }
}

#[test]
fn expired_partial_rpc_drops_state_and_forbids_restart() {
    let mut state = FsState::new("test".into());
    state.rpc_verb = RpcVerb::Segmented;
    state.phase = Phase::Proto(0);
    let mut input = Parts::new(Part::Request, Kind::Msg1);
    assert!(input.push(b"part \xc0\x01\0\0\0\0\0\0a").unwrap().is_none());
    state.transfer = Some(Box::new(Transfer {
        deadline: Instant::now(),
        input,
        protocol: Some(Protocol::Server(Box::new(|_| panic!()))),
        output: VecDeque::new(),
        sent: 0,
    }));
    assert!(rpc_write(&mut state, b"part \xc0\x01\0\0\x01\0\0\0b").is_err());
    assert!(state.transfer.is_none());
    assert_eq!(state.phase, Phase::Broken);
    assert!(rpc_write(&mut state, b"start proto=noise_ik").is_err());
}

/// Per-open-fid state (`struct Fsstate`, `factotum/dat.h:46-75`).
#[derive(Debug)]
pub struct FsState {
    pub sysuser: String,
    pub listoff: usize,
    pub listbyte: usize,
    pub dirindex: usize,
    pending: bool,
    rpc_verb: RpcVerb,
    rpc_arg: Vec<u8>,
    transfer: Option<Box<Transfer>>,
    pub err: String,
    pub keyinfo: String,
    pub phase: Phase,
    pub haveai: bool,
    pub ai: Option<AuthInfo>,
    pub seqnum: u32,
    pub attr: AttrList,
    pub proto: Option<ProtoKind>,
    pub ps: Option<ProtoState>,
}

impl FsState {
    pub fn new(sysuser: String) -> Self {
        Self {
            sysuser,
            listoff: 0,
            listbyte: 0,
            dirindex: 0,
            pending: false,
            rpc_verb: RpcVerb::Unknown,
            rpc_arg: Vec::new(),
            transfer: None,
            err: "factotum/fs.c no error".to_string(),
            keyinfo: String::new(),
            phase: Phase::Notstarted,
            haveai: false,
            ai: None,
            seqnum: 0,
            attr: AttrList::new(),
            proto: None,
            ps: None,
        }
    }

    pub fn phase_name(&self, phase: Phase) -> String {
        if self.phase == Phase::Broken {
            return "Broken".to_string();
        }
        match phase {
            Phase::Broken => "Broken".to_string(),
            Phase::Established => "Established".to_string(),
            Phase::Notstarted => "Notstarted".to_string(),
            Phase::Proto(n) => self
                .ps
                .as_ref()
                .and_then(|p| p.phase_name(n))
                .map_or_else(|| n.to_string(), str::to_string),
        }
    }

    pub fn abort_segments(&mut self) {
        if self.rpc_verb == RpcVerb::Segmented {
            self.phase = Phase::Broken;
            self.transfer = None;
            self.pending = false;
            zeroize_bytes(&mut self.rpc_arg);
            self.rpc_arg.clear();
        }
    }

    /// `failure` (`util.c:269-285`): store error in `fss.err` and `last_err`,
    /// log it, and return `RpcOutcome::Failure`.
    pub fn fail<E: Env>(&mut self, ctx: &mut CoreCtx<'_, E>, msg: &str) -> RpcOutcome {
        // Cap to `ERRMAX - 1` (127 bytes) matching `char err[ERRMAX]`.
        let mut s = msg.to_string();
        if s.len() > 127 {
            let mut end = 127;
            while end > 0 && !s.is_char_boundary(end) {
                end -= 1;
            }
            s.truncate(end);
        }
        self.err.clone_from(&s);
        *ctx.last_err = s;
        ctx.flog(format!("{}: failure {}", self.seqnum, self.err));
        RpcOutcome::Failure
    }

    /// `phaseerror` (`util.c:627-633`).
    pub fn phase_error(&self, op: &str) -> RpcOutcome {
        RpcOutcome::Phase(format!(
            "protocol phase error: {op} in state {}",
            self.phase_name(self.phase)
        ))
    }
}

/// Handle a `Twrite` to `/mnt/factotum/rpc` (`rpc.c:70-98`).
pub fn rpc_write(fss: &mut FsState, data: &[u8]) -> Result<u32, String> {
    if data.len() >= MAX_RPC {
        fss.abort_segments();
        return Err(E_TOOLARGE.to_string());
    }
    if fss.pending {
        fss.abort_segments();
        return Err("rpc already pending; read to clear".to_string());
    }
    let segmented_start = data.starts_with(b"start proto=noise_ik");
    if data.starts_with(b"start2 ") {
        return Err("unknown verb".into());
    }
    if fss.rpc_verb == RpcVerb::Segmented || segmented_start {
        if fss.rpc_verb != RpcVerb::Segmented && fss.phase != Phase::Notstarted {
            return Err("start requires a fresh fid".into());
        }
        fss.rpc_verb = RpcVerb::Segmented;
        if matches!(fss.phase, Phase::Broken | Phase::Established)
            || fss.transfer.as_ref().is_some_and(|t| Instant::now() >= t.deadline)
        {
            fss.abort_segments();
            return Err("closed segmented RPC".into());
        }
        fss.rpc_arg = data.to_vec();
        fss.pending = true;
        return Ok(data.len() as u32);
    }
    match data.iter().position(|&b| b == b' ') {
        Some(sp) => {
            fss.rpc_verb = RpcVerb::classify(&data[..sp]);
            fss.rpc_arg = data[sp + 1..].to_vec();
        }
        None => {
            fss.rpc_verb = RpcVerb::classify(data);
            fss.rpc_arg.clear();
        }
    }
    fss.pending = true;
    Ok(data.len() as u32)
}

fn ret_string(fss: &mut FsState, out: &mut [u8], s: &str) -> Result<usize, String> {
    let bytes = s.as_bytes();
    let n = bytes.len().min(out.len());
    out[..n].copy_from_slice(&bytes[..n]);
    fss.pending = false;
    Ok(n)
}

fn ret_rpc(fss: &mut FsState, out: &mut [u8], outcome: RpcOutcome) -> Result<usize, String> {
    match outcome {
        RpcOutcome::Ok => ret_string(fss, out, "ok"),
        RpcOutcome::OkBytes(n) => {
            fss.pending = false;
            Ok(n)
        }
        RpcOutcome::Failure => {
            let msg = format!("error {}", fss.err);
            ret_string(fss, out, &msg)
        }
        RpcOutcome::NeedKey => {
            // No blocking `needkey` UI reader in r9 -> synchronous reply (`rpc.c:132-135`).
            let msg = format!("needkey {}", fss.keyinfo);
            ret_string(fss, out, &msg)
        }
        RpcOutcome::Toosmall(n) => {
            let msg = format!("toosmall {n}");
            ret_string(fss, out, &msg)
        }
        RpcOutcome::Phase(msg) => {
            let reply = format!("phase {msg}");
            ret_string(fss, out, &reply)
        }
        RpcOutcome::Confirm => {
            // `confirm.c:103-106`: `if(*confirminuse == 0) respond(r, "confirm is closed")`.
            Err("confirm is closed".to_string())
        }
    }
}

fn rdwr_check(fss: &mut FsState, out: &mut [u8]) -> Option<Result<usize, String>> {
    if fss.ps.is_none() {
        return Some(ret_string(fss, out, "error no current protocol"));
    }
    match fss.phase {
        Phase::Notstarted => Some(ret_string(fss, out, "protocol not started")),
        Phase::Broken => {
            let msg = format!("error {}", fss.err);
            Some(ret_string(fss, out, &msg))
        }
        Phase::Established => {
            let msg = if fss.haveai { "done haveai" } else { "done" };
            Some(ret_string(fss, out, msg))
        }
        Phase::Proto(_) => None,
    }
}

/// In-process certified Noise, using the same explicit callback as `FactotumFs::with_noise`.
pub fn local_noise<E: crate::proto::noise_ik::Provider>(
    ctx: &mut CoreCtx<'_, E>,
    user: String,
) -> segments::Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
    local_segments(ctx, user, crate::proto::noise_ik::start)
}

/// In-process login uses the same write/read path as a mounted RPC file.
pub fn local_segments<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    user: String,
    start: SegmentStart<E>,
) -> segments::Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
    let mut state = FsState::new(user);
    segments::Rpc::new(
        move |request: &[u8]| {
            rpc_write(&mut state, request)?;
            let mut reply = vec![0; MAX_RPC];
            let n = rpc_read_with(&mut state, ctx, &mut reply, Some(start))?;
            reply.truncate(n);
            Ok(reply)
        },
        MAX_RPC,
    )
    .expect("MAX_RPC fits the minimum read")
}

/// Handle a `Tread` from `/mnt/factotum/rpc` (`rpc.c:238-359`).
pub fn rpc_read<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    out: &mut [u8],
) -> Result<usize, String> {
    rpc_read_with(fss, ctx, out, None)
}

pub fn rpc_read_with<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    out: &mut [u8],
    start: Option<SegmentStart<E>>,
) -> Result<usize, String> {
    rpc_read_with_node(fss, ctx, out, start, None)
}

pub fn rpc_read_with_node<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    out: &mut [u8],
    start: Option<SegmentStart<E>>,
    node: Option<SegmentNode<E>>,
) -> Result<usize, String> {
    if out.len() < MIN_RPC_READ {
        fss.abort_segments();
        return Err("rpc read too small".to_string());
    }
    if !fss.pending {
        fss.abort_segments();
        return Err("no rpc pending".to_string());
    }
    match fss.rpc_verb {
        RpcVerb::Segmented => {
            fss.pending = false;
            let result = if let Some(t) = &mut fss.transfer {
                t.step(&fss.rpc_arg, out)
            } else {
                Transfer::start(ctx, &fss.sysuser, &fss.rpc_arg, start).map(|t| {
                    fss.phase = Phase::Proto(0);
                    fss.transfer = Some(Box::new(t));
                    out[..2].copy_from_slice(b"ok");
                    2
                })
            };
            zeroize_bytes(&mut fss.rpc_arg);
            fss.rpc_arg.clear();
            if result.is_err() || fss.transfer.as_ref().is_none_or(|t| Instant::now() >= t.deadline)
            {
                fss.abort_segments();
                zeroize_bytes(out);
                return Err("segmented RPC failed".into());
            }
            if fss.transfer.as_ref().is_some_and(|t| t.protocol.is_none() && t.output.is_empty()) {
                fss.transfer = None;
                fss.phase = Phase::Established;
            }
            result
        }
        RpcVerb::Unknown => ret_string(fss, out, "error unknown verb"),
        RpcVerb::Start => {
            if fss.phase != Phase::Notstarted {
                ctx.flog(format!(
                    "{}: implicit close due to second start; old attr '{}'",
                    fss.seqnum,
                    fss.attr.fmt_attrs()
                ));
                fss.ps = None;
                fss.proto = None;
                fss.attr = AttrList::new();
                fss.haveai = false;
                fss.ai = None;
                fss.phase = Phase::Notstarted;
            }
            let arg_str = String::from_utf8_lossy(&fss.rpc_arg).into_owned();
            let attr = AttrList::parse(&arg_str);
            let Some(proto_name) = attr.find_val("proto").map(str::to_string) else {
                return ret_string(fss, out, "error did not specify proto");
            };
            let Some(proto) = ProtoKind::from_name(&proto_name) else {
                let msg = format!("error unknown protocol {}", quote(&proto_name));
                return ret_string(fss, out, &msg);
            };
            if proto.is_legacy() && !ctx.legacy {
                let msg = format!("error {}", crate::proto::legacy_refusal(proto));
                return ret_string(fss, out, &msg);
            }
            fss.attr = attr;
            fss.proto = Some(proto);
            *ctx.seqnum = ctx.seqnum.wrapping_add(1);
            fss.seqnum = *ctx.seqnum;
            let ret = proto_init(proto, fss, ctx);
            let logged_attr = fss.attr.clone();
            ctx.log_start(&logged_attr, fss, &ret);
            if !matches!(ret, RpcOutcome::Ok) {
                fss.attr = AttrList::new();
                fss.proto = None;
                fss.ps = None;
                fss.phase = Phase::Notstarted;
            }
            ret_rpc(fss, out, ret)
        }
        RpcVerb::Read => {
            if fss.rpc_arg.first().copied().unwrap_or(0) != 0 {
                return ret_string(fss, out, "error read needs no parameters");
            }
            if let Some(early) = rdwr_check(fss, out) {
                return early;
            }
            let ophase = fss.phase;
            let ret = proto_read(fss, ctx, &mut out[3..]);
            ctx.log_rdwr(fss, "read", ret.bytes_len(), ophase, &ret);
            match ret {
                RpcOutcome::OkBytes(0) => {
                    out[..2].copy_from_slice(b"ok");
                    fss.pending = false;
                    Ok(2)
                }
                RpcOutcome::OkBytes(count) => {
                    out[..3].copy_from_slice(b"ok ");
                    fss.pending = false;
                    Ok(3 + count)
                }
                other => ret_rpc(fss, out, other),
            }
        }
        RpcVerb::Write => {
            if let Some(early) = rdwr_check(fss, out) {
                return early;
            }
            let ophase = fss.phase;
            let data = fss.rpc_arg.clone();
            let ret = proto_write(fss, ctx, &data);
            ctx.log_rdwr(fss, "write", data.len(), ophase, &ret);
            ret_rpc(fss, out, ret)
        }
        RpcVerb::Authinfo => {
            if fss.phase != Phase::Established {
                return ret_string(fss, out, "error authentication unfinished");
            }
            if !fss.haveai {
                return ret_string(fss, out, "error no authinfo available");
            }
            let Some(mut ai) = fss.ai.clone() else {
                return ret_string(fss, out, "error no authinfo available");
            };
            let suid_str = String::from_utf8_lossy(&ai.suid).into_owned();
            let mut rand20 = [0u8; 20];
            ctx.env.fill_random(&mut rand20);
            let (cap_str, mut hash) = cap::mkcap_with_random(&fss.sysuser, &suid_str, &rand20);
            zeroize_bytes(&mut rand20);
            if ctx.env.register_caphash(&hash) {
                ai.cap = cap_str.into_bytes();
            } else {
                ai.cap.clear();
            }
            zeroize_bytes(&mut hash);
            let Some(n) = ai.encode_into(&mut out[3..]) else {
                return ret_string(fss, out, "error read too small");
            };
            out[..3].copy_from_slice(b"ok ");
            fss.pending = false;
            Ok(3 + n)
        }
        RpcVerb::LocalNode => {
            let Some(lookup) = node else {
                return ret_string(fss, out, "error unknown verb");
            };
            let arg = String::from_utf8_lossy(&fss.rpc_arg).into_owned();
            fss.pending = false;
            match lookup(ctx, &fss.sysuser, &arg) {
                Ok(id) => {
                    const HEX: &[u8; 16] = b"0123456789abcdef";
                    if out.len() < 3 + 32 {
                        return Err("rpc read too small".to_string());
                    }
                    out[..3].copy_from_slice(b"ok ");
                    for (i, byte) in id.iter().enumerate() {
                        out[3 + 2 * i] = HEX[(byte >> 4) as usize];
                        out[4 + 2 * i] = HEX[(byte & 0x0f) as usize];
                    }
                    Ok(35)
                }
                Err(_) => ret_string(fss, out, "error local node unavailable"),
            }
        }
        RpcVerb::Attr => {
            let msg = format!("ok {}", fss.attr.fmt_attrs());
            ret_string(fss, out, &msg)
        }
    }
}

/// Handle a `Twrite` to `/mnt/factotum/ctl` (`rpc.c:385-508`).
pub fn ctl_write<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    input: &str,
    atzero: bool,
) -> Result<(), String> {
    if input.as_bytes().contains(&0) {
        let trimmed = input.trim_end_matches('\n');
        if let Some(rest) = trimmed
            .strip_prefix("key ")
            .or_else(|| trimmed.strip_prefix("delkey "))
        {
            let attr = AttrList::parse(rest);
            if crate::wifi::looks_wifi_key(&attr)
                || rest.contains("service=wifi")
                || input.contains("service=wifi")
            {
                return Err("wifi: control character in key".to_string());
            }
        }
    }
    let s = match input.find('\0') {
        Some(pos) => &input[..pos],
        None => input,
    };
    if s.is_empty() || s.starts_with('#') {
        return Ok(());
    }
    let line = match s.find('\n') {
        Some(nl) => {
            if nl + 1 < s.len() {
                return Err("multiline write not allowed".to_string());
            }
            &s[..nl]
        }
        None => s,
    };
    let (verb, rest) = match line.split_once(' ') {
        Some((v, r)) => (v, r),
        None => (line, ""),
    };
    match verb {
        "debug" => {
            *ctx.debug = !*ctx.debug;
            Ok(())
        }
        "delkey" => {
            let attr = AttrList::parse(rest);
            for a in attr.iter() {
                if a.kind != AttrKind::Query && a.name.starts_with('!') {
                    return Err(
                        "only !private? patterns are allowed for private fields".to_string()
                    );
                }
            }
            let backup = if ctx.vault.is_some() { Some(ctx.ring.clone()) } else { None };
            let wifi_before = crate::wifi::wifi_key_count(ctx.ring);
            let nmatch = ctx.ring.del_keys(&attr);
            if nmatch == 0 {
                return Err("found no keys to delete".to_string());
            }
            if ctx.vault.is_some()
                && crate::wifi::wifi_key_count(ctx.ring) != wifi_before
                && let Err(e) = crate::vault::rewrite_unlocked(ctx)
            {
                if let Some(backup) = backup {
                    *ctx.ring = backup;
                }
                return Err(e);
            }
            Ok(())
        }
        "key" => {
            let parsed = AttrList::parse(rest);
            let mut protos = Vec::new();
            let mut privattr = AttrList::new();
            let mut pubattr = AttrList::new();
            for a in parsed.0.iter() {
                if a.name == "proto" {
                    protos.push(a.clone());
                } else if a.name.starts_with('!') {
                    privattr.0.push(a.clone());
                } else {
                    pubattr.0.push(a.clone());
                }
            }
            if protos.is_empty() {
                return Err("key without protos".to_string());
            }
            if protos.iter().any(|p| p.val == "pass") && crate::wifi::looks_wifi_key(&parsed) {
                return crate::wifi::ctl_add(ctx, &parsed);
            }
            if let [only] = protos.as_slice()
                && crate::meshkey::wants(&only.val, &pubattr, &privattr)
            {
                return crate::meshkey::ctl_key(ctx, pubattr, privattr);
            }
            let mut last_err: Option<String> = None;
            for pa in protos {
                let Some(proto) = ProtoKind::from_name(&pa.val) else {
                    last_err = Some(format!("unknown proto {}", pa.val));
                    continue;
                };
                if !proto.takes_keys() {
                    last_err = Some(format!("proto {} doesn't take keys", proto.name()));
                    continue;
                }
                let full_attr = with_proto_prefix(proto.name(), &pubattr);
                if let Err(err) = crate::meshkey::validate_key_line(proto, &full_attr, &privattr) {
                    last_err = Some(err);
                    continue;
                }
                if let Err(err) = proto.add_key(ctx.ring, full_attr, privattr.clone(), atzero) {
                    last_err = Some(err);
                }
            }
            match last_err {
                Some(err) => Err(err),
                None => Ok(()),
            }
        }
        "unlock" => {
            let mut attr = AttrList::parse(rest);
            let path = attr.find_val("vault").ok_or("unlock: no vault=")?.to_string();
            let result = match attr.find_val("!passphrase") {
                Some(pass) => {
                    let user = attr.find_val("user").map(str::to_string);
                    crate::meshkey::unlock_profile(ctx, &path, pass.as_bytes(), user.as_deref())
                        .map(|_| ())
                }
                None => Err("unlock: no !passphrase=".to_string()),
            };
            for a in attr.0.iter_mut() {
                crate::keyring::zeroize_string(&mut a.val);
            }
            result
        }
        "seal" => crate::meshkey::ctl_seal(ctx, rest),
        _ => Err("unknown verb".to_string()),
    }
}

/// Fill `out` with masked key lines starting at `fss.listoff` (`fs.c:435-481`).
pub fn read_key_list(
    ring: &KeyRing,
    owner: &str,
    askforkeys: bool,
    fss: &mut FsState,
    out: &mut [u8],
) -> usize {
    let empty = AttrList::new();
    let mut written = 0usize;
    loop {
        let q = KeyQuery {
            sysuser: Some(&fss.sysuser),
            attr0: &empty,
            attr1: &empty,
            noconf: false,
            skip: fss.listoff,
            usedisabled: true,
        };
        let key = match ring.find_key(owner, askforkeys, &q) {
            FindKeyResult::Found(k) => k,
            _ => break,
        };
        let line = key.format_ctl_line();
        let bytes = line.as_bytes();
        // Match `keylist` (`fs.c:473-479`): `snprint` reserves 1 byte for NUL,
        // so a line of length `L` fits iff `L + 1 <= remaining`.
        if bytes.len() + 1 > out.len() - written {
            break;
        }
        out[written..written + bytes.len()].copy_from_slice(bytes);
        written += bytes.len();
        fss.listoff += 1;
    }
    written
}

/// Stream the full masked ctl listing by byte offset for the 9P `ctl` file.
pub fn read_ctl_listing(
    ring: &KeyRing,
    owner: &str,
    askforkeys: bool,
    fss: &mut FsState,
    out: &mut [u8],
) -> usize {
    let empty = AttrList::new();
    let mut listing = Vec::new();
    let mut skip = 0usize;
    loop {
        let q = KeyQuery {
            sysuser: Some(&fss.sysuser),
            attr0: &empty,
            attr1: &empty,
            noconf: false,
            skip,
            usedisabled: true,
        };
        let key = match ring.find_key(owner, askforkeys, &q) {
            FindKeyResult::Found(k) => k,
            _ => break,
        };
        listing.extend_from_slice(key.format_ctl_line().as_bytes());
        skip += 1;
    }
    if fss.listbyte >= listing.len() {
        return 0;
    }
    let take = (listing.len() - fss.listbyte).min(out.len());
    out[..take].copy_from_slice(&listing[fss.listbyte..fss.listbyte + take]);
    fss.listbyte += take;
    take
}

/// Fill `out` with protocol names starting at `fss.listoff` (`fs.c:484-496`).
/// Without `legacy` the ticket line is not listed.
pub fn read_proto_list(fss: &mut FsState, out: &mut [u8], legacy: bool) -> usize {
    let protos: Vec<ProtoKind> = crate::proto::listed_protos(legacy).collect();
    let mut written = 0usize;
    while fss.listoff < protos.len() {
        let name = protos[fss.listoff].name().as_bytes();
        let need = name.len() + 1;
        if need > out.len() - written {
            break;
        }
        out[written..written + name.len()].copy_from_slice(name);
        out[written + name.len()] = b'\n';
        written += need;
        fss.listoff += 1;
    }
    written
}

#[cfg(test)]
mod verb_tests {
    use super::*;
    use crate::wire::{TICKETLEN, TICKREQLEN};

    struct NeverEnv;
    impl Env for NeverEnv {
        fn fill_random(&mut self, dst: &mut [u8]) {
            dst.fill(0);
        }
        fn register_caphash(&mut self, _: &[u8; 20]) -> bool {
            false
        }
        fn get_as_tickets(&mut self, _: &str, _: &[u8; TICKREQLEN]) -> Result<[u8; 2 * TICKETLEN], String> {
            Err("no auth server".into())
        }
    }

    #[test]
    fn rejects_start2_and_legacy_noise_verbs() {
        let mut ring = KeyRing::new();
        let mut env = NeverEnv;
        let mut vault = None;
        let mut log = LogBuf::new();
        let mut err = String::new();
        let mut debug = false;
        let mut seqnum = 0;
        let mut c = CoreCtx {
            ring: &mut ring,
            owner: "owner",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut debug,
            seqnum: &mut seqnum,
            log: &mut log,
            last_err: &mut err,
            env: &mut env,
            vault: &mut vault,
        };
        let mut state = FsState::new("owner".into());
        assert!(rpc_write(&mut state, b"start2 proto=noise_ik role=server profile=x").is_err());

        let mut legacy = FsState::new("owner".into());
        rpc_write(&mut legacy, b"start proto=noise_ik role=client dom=lab.r9").unwrap();
        let mut out = [0u8; 64];
        assert!(rpc_read(&mut legacy, &mut c, &mut out).is_err());
        assert_eq!(legacy.phase, Phase::Broken);

        let mut missing = FsState::new("owner".into());
        rpc_write(&mut missing, b"start proto=noise_ik role=client profile=import").unwrap();
        let mut out = [0u8; 64];
        assert!(rpc_read(&mut missing, &mut c, &mut out).is_err());
        assert_eq!(missing.phase, Phase::Broken);

        let mut plain = FsState::new("owner".into());
        assert!(rpc_write(&mut plain, b"start proto=noise_ik dom=lab.r9").is_ok());
        let mut out = [0u8; 64];
        assert!(rpc_read(&mut plain, &mut c, &mut out).is_err());
    }
}
