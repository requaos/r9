//! `p9any` — Plan 9 authentication protocol negotiator (`factotum/p9any.c`).
//!
//! Server speaks Harvey's v1 (`"p9sk1@<dom>\0"` -> `"p9sk1 <dom>\0"` ->
//! `SRelay` directly); client accepts both v1 and v2 (`"v.2 p9sk1@<dom>\0"`
//! -> `"p9sk1 <dom>\0"` -> `"OK\0"` -> `CRelay`).

use r9_cmdlib::quote;

use crate::attr::{AttrList, tokenize_donor};
use crate::env::Env;
use crate::keyring::{FindKeyResult, Key, KeyQuery};
use crate::proto::{
    E_BADARG, E_NEGOTIATION, NEGOTIABLE_PROTOS, ProtoKind, ProtoState, is_client, proto_init,
    proto_read, proto_write,
};
use crate::rpc::{CoreCtx, FsState, Phase, RpcOutcome};

const C_NEED_PROTOS: u8 = 0;
const C_HAVE_PROTO: u8 = 1;
const C_NEED_OK: u8 = 2;
const C_RELAY: u8 = 3;
const S_HAVE_PROTOS: u8 = 4;
const S_NEED_PROTO: u8 = 5;
const S_HAVE_OK: u8 = 6;
const S_RELAY: u8 = 7;

#[derive(Debug)]
pub struct P9AnyState {
    subfss: Option<Box<FsState>>,
    subproto: Option<ProtoKind>,
    subdom: String,
    keyasked: usize,
    version: i32,
}

pub fn phase_name(phase: u8) -> Option<&'static str> {
    match phase {
        C_NEED_PROTOS => Some("CNeedProtos"),
        C_HAVE_PROTO => Some("CHaveProto"),
        C_NEED_OK => Some("CNeedOK"),
        C_RELAY => Some("CRelay"),
        S_HAVE_PROTOS => Some("SHaveProtos"),
        S_NEED_PROTO => Some("SNeedProto"),
        S_HAVE_OK => Some("SHaveOK"),
        S_RELAY => Some("SRelay"),
        _ => None,
    }
}

fn find_negotiable(tok: &str) -> Option<ProtoKind> {
    let name = tok.split_once('@').map_or(tok, |(p, _)| p);
    NEGOTIABLE_PROTOS.iter().copied().find(|p| p.name() == name)
}

fn get_dom(tok: &str) -> &str {
    tok.split_once('@').map_or("", |(_, d)| d)
}

fn parse_c_atoi(s: &str) -> i32 {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let neg = if i < bytes.len() && bytes[i] == b'-' {
        i += 1;
        true
    } else if i < bytes.len() && bytes[i] == b'+' {
        i += 1;
        false
    } else {
        false
    };
    let mut acc: i32 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        acc = acc.wrapping_mul(10).wrapping_add((bytes[i] - b'0') as i32);
        i += 1;
    }
    if neg { acc.wrapping_neg() } else { acc }
}

fn cstr_str(data: &[u8]) -> String {
    let end = data.iter().position(|&b| b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn setup_subfss(fss: &mut FsState, subproto: ProtoKind, key: &Key) -> Box<FsState> {
    fss.attr.set_str(&format!("proto={}", quote(subproto.name())));
    let dom = key.attr.find_val("dom").unwrap_or("");
    fss.attr.set_str(&format!("dom={}", quote(dom)));
    let mut sub = Box::new(FsState::new(fss.sysuser.clone()));
    sub.attr = fss.attr.clone();
    sub.proto = Some(subproto);
    sub.phase = Phase::Notstarted;
    sub.seqnum = fss.seqnum;
    sub
}

fn pass_ret(fss: &mut FsState, sub: &mut FsState, ret: RpcOutcome) -> RpcOutcome {
    match ret {
        RpcOutcome::Failure => {
            if sub.phase == Phase::Broken {
                fss.phase = Phase::Broken;
            }
            fss.err.clone_from(&sub.err);
            RpcOutcome::Failure
        }
        RpcOutcome::NeedKey => {
            fss.keyinfo.clone_from(&sub.keyinfo);
            RpcOutcome::NeedKey
        }
        RpcOutcome::Ok => {
            if sub.haveai {
                fss.haveai = true;
                fss.ai = sub.ai.take();
                sub.haveai = false;
            }
            if sub.phase == Phase::Established {
                fss.phase = Phase::Established;
            }
            RpcOutcome::Ok
        }
        RpcOutcome::OkBytes(n) => {
            if sub.haveai {
                fss.haveai = true;
                fss.ai = sub.ai.take();
                sub.haveai = false;
            }
            if sub.phase == Phase::Established {
                fss.phase = Phase::Established;
            }
            RpcOutcome::OkBytes(n)
        }
        other => other,
    }
}

pub fn init<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>) -> RpcOutcome {
    let is_cli = match is_client(fss.attr.find_val("role")) {
        Ok(b) => b,
        Err(msg) => return fss.fail(ctx, &msg),
    };
    fss.phase = Phase::Proto(if is_cli { C_NEED_PROTOS } else { S_HAVE_PROTOS });
    fss.ps = Some(ProtoState::P9Any(P9AnyState {
        subfss: None,
        subproto: None,
        subdom: String::new(),
        keyasked: 0,
        version: 1,
    }));
    RpcOutcome::Ok
}

pub fn read<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, out: &mut [u8]) -> RpcOutcome {
    match fss.phase {
        Phase::Proto(S_HAVE_PROTOS) => {
            let mut negstr = String::new();
            let mut m = 0usize;
            let empty = AttrList::new();
            for &proto in NEGOTIABLE_PROTOS {
                let mut anew = fss.attr.clone();
                anew.set_str(&format!("proto={} dom?", quote(proto.name())));
                let mut skip = 0usize;
                loop {
                    let q = KeyQuery {
                        sysuser: None,
                        attr0: &anew,
                        attr1: &empty,
                        noconf: true,
                        skip,
                        usedisabled: false,
                    };
                    match ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q) {
                        FindKeyResult::Found(k) => {
                            if m > 0 {
                                negstr.push(' ');
                            }
                            m += 1;
                            negstr.push_str(proto.name());
                            negstr.push('@');
                            negstr.push_str(k.attr.find_val("dom").unwrap_or(""));
                            skip += 1;
                        }
                        _ => break,
                    }
                }
            }
            if m == 0 {
                return fss.fail(ctx, E_NEGOTIATION);
            }
            let need = negstr.len() + 1;
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            out[..negstr.len()].copy_from_slice(negstr.as_bytes());
            out[negstr.len()] = 0;
            fss.phase = Phase::Proto(S_NEED_PROTO);
            RpcOutcome::OkBytes(need)
        }
        Phase::Proto(C_HAVE_PROTO) => {
            let Some(ProtoState::P9Any(s)) = fss.ps.as_ref() else {
                return fss.phase_error("read");
            };
            let Some(subproto) = s.subproto else {
                return fss.phase_error("read");
            };
            let msg = format!("{} {}", subproto.name(), s.subdom);
            let need = msg.len() + 1;
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            out[..msg.len()].copy_from_slice(msg.as_bytes());
            out[msg.len()] = 0;
            let v1 = s.version == 1;
            fss.phase = Phase::Proto(if v1 { C_RELAY } else { C_NEED_OK });
            RpcOutcome::OkBytes(need)
        }
        Phase::Proto(S_HAVE_OK) => {
            if out.len() < 3 {
                return RpcOutcome::Toosmall(3);
            }
            out[..3].copy_from_slice(b"OK\0");
            fss.phase = Phase::Proto(S_RELAY);
            RpcOutcome::OkBytes(3)
        }
        Phase::Proto(C_RELAY | S_RELAY) => {
            let mut ps = match fss.ps.take() {
                Some(ProtoState::P9Any(s)) => s,
                other => {
                    fss.ps = other;
                    return fss.phase_error("read");
                }
            };
            let ret = match ps.subfss.as_mut() {
                Some(sub) => {
                    let ophase = sub.phase;
                    let r = proto_read(sub, ctx, out);
                    ctx.log_rdwr(sub, "read", r.bytes_len(), ophase, &r);
                    pass_ret(fss, sub, r)
                }
                None => fss.phase_error("read"),
            };
            fss.ps = Some(ProtoState::P9Any(ps));
            ret
        }
        _ => fss.phase_error("read"),
    }
}

pub fn write<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, data: &[u8]) -> RpcOutcome {
    match fss.phase {
        Phase::Proto(C_NEED_PROTOS) => write_c_need_protos(fss, ctx, data),
        Phase::Proto(S_NEED_PROTO) => write_s_need_proto(fss, ctx, data),
        Phase::Proto(C_NEED_OK) => {
            if data.len() < 3 {
                return RpcOutcome::Toosmall(3);
            }
            if cstr_str(data) != "OK" {
                return fss.fail(ctx, "server gave up");
            }
            fss.phase = Phase::Proto(C_RELAY);
            RpcOutcome::Ok
        }
        Phase::Proto(C_RELAY | S_RELAY) => {
            let mut ps = match fss.ps.take() {
                Some(ProtoState::P9Any(s)) => s,
                other => {
                    fss.ps = other;
                    return fss.phase_error("write");
                }
            };
            let ret = match ps.subfss.as_mut() {
                Some(sub) => {
                    let ophase = sub.phase;
                    let r = proto_write(sub, ctx, data);
                    ctx.log_rdwr(sub, "write", data.len(), ophase, &r);
                    pass_ret(fss, sub, r)
                }
                None => fss.phase_error("write"),
            };
            fss.ps = Some(ProtoState::P9Any(ps));
            ret
        }
        _ => fss.phase_error("write"),
    }
}

fn write_c_need_protos<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    data: &[u8],
) -> RpcOutcome {
    if data.is_empty() || data[data.len() - 1] != 0 {
        return RpcOutcome::Toosmall(2048);
    }
    let text = cstr_str(data);
    let tokens = tokenize_donor(&text, 20);
    let mut ps = match fss.ps.take() {
        Some(ProtoState::P9Any(s)) => s,
        other => {
            fss.ps = other;
            return fss.phase_error("write");
        }
    };

    if let Some(first) = tokens.first()
        && let Some(ver_s) = first.strip_prefix("v.")
    {
        ps.version = parse_c_atoi(ver_s);
        if ps.version != 2 {
            fss.ps = Some(ProtoState::P9Any(ps));
            return fss.fail(ctx, "unknown version of p9any");
        }
    }

    let mut anew = fss.attr.clone();
    anew.del("proto");
    anew.del("role");
    let mut anewsf = anew.clone();
    anewsf.del("user");
    let user = anew.find_val("user").map(str::to_string);

    let start_idx = if ps.version == 1 { 0 } else { 1 };
    let mut found: Option<(ProtoKind, String, Key)> = None;
    for tok in tokens.iter().skip(start_idx) {
        let Some(p) = find_negotiable(tok) else {
            continue;
        };
        let dom = get_dom(tok);
        let mut ret: Option<FindKeyResult> = None;
        if user.is_none() || user.as_deref() == Some(fss.sysuser.as_str()) {
            let qattr = AttrList::parse(&format!(
                "proto={} dom={} role=speakfor {}",
                quote(p.name()),
                quote(dom),
                p.key_prompt()
            ));
            let q = KeyQuery {
                sysuser: None,
                attr0: &anewsf,
                attr1: &qattr,
                noconf: false,
                skip: 0,
                usedisabled: false,
            };
            ret = Some(ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q));
        }
        let need_client = matches!(ret, None | Some(FindKeyResult::Failure(_)));
        if need_client {
            let qattr = AttrList::parse(&format!(
                "proto={} dom={} role=client {}",
                quote(p.name()),
                quote(dom),
                p.key_prompt()
            ));
            let q = KeyQuery {
                sysuser: Some(&fss.sysuser),
                attr0: &anew,
                attr1: &qattr,
                noconf: false,
                skip: 0,
                usedisabled: false,
            };
            ret = Some(ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q));
        }
        match ret {
            Some(FindKeyResult::Confirm) => {
                fss.ps = Some(ProtoState::P9Any(ps));
                return RpcOutcome::Confirm;
            }
            Some(FindKeyResult::Found(k)) => {
                found = Some((p, dom.to_string(), k));
                break;
            }
            Some(FindKeyResult::NeedKey { keyinfo, err }) => {
                *ctx.last_err = err;
                fss.keyinfo = keyinfo;
            }
            Some(FindKeyResult::Failure(err)) => {
                *ctx.last_err = err;
            }
            None => {}
        }
    }

    // No acceptable key yet: walk tokens one by one matching `p9any.c:320-340`.
    let mut asking = false;
    if found.is_none() {
        while !asking && ps.keyasked < tokens.len() {
            let tok = &tokens[ps.keyasked];
            let Some(p) = find_negotiable(tok) else {
                ps.keyasked += 1;
                continue;
            };
            let dom = get_dom(tok);
            let qattr = AttrList::parse(&format!(
                "proto={} dom={} role=client {}",
                quote(p.name()),
                quote(dom),
                p.key_prompt()
            ));
            let q = KeyQuery {
                sysuser: Some(&fss.sysuser),
                attr0: &anew,
                attr1: &qattr,
                noconf: false,
                skip: 0,
                usedisabled: false,
            };
            let res = ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q);
            ps.keyasked += 1;
            match res {
                FindKeyResult::Found(k) => {
                    found = Some((p, dom.to_string(), k));
                }
                FindKeyResult::NeedKey { keyinfo, err } => {
                    *ctx.last_err = err;
                    fss.keyinfo = keyinfo;
                    asking = true;
                    break;
                }
                FindKeyResult::Failure(err) => {
                    *ctx.last_err = err;
                    found = None;
                }
                FindKeyResult::Confirm => {
                    found = None;
                }
            }
        }
    }

    let Some((subproto, subdom, key)) = found else {
        let keyasked = ps.keyasked;
        fss.ps = Some(ProtoState::P9Any(ps));
        if asking {
            return RpcOutcome::NeedKey;
        }
        if keyasked > 0 {
            let last = ctx.last_err.clone();
            return fss.fail(ctx, &last);
        }
        return fss.fail(ctx, E_NEGOTIATION);
    };

    ps.subdom = subdom;
    ps.subproto = Some(subproto);
    let mut sub = setup_subfss(fss, subproto, &key);
    let init_ret = proto_init(subproto, &mut sub, ctx);
    ctx.log_start(&sub.attr, &sub, &init_ret);
    if matches!(init_ret, RpcOutcome::Ok) {
        fss.phase = Phase::Proto(C_HAVE_PROTO);
    }
    let out = pass_ret(fss, &mut sub, init_ret);
    ps.subfss = Some(sub);
    fss.ps = Some(ProtoState::P9Any(ps));
    out
}

fn write_s_need_proto<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    data: &[u8],
) -> RpcOutcome {
    if data.is_empty() || data[data.len() - 1] != 0 {
        return RpcOutcome::Toosmall(data.len() + 1);
    }
    let text = cstr_str(data);
    let tokens = tokenize_donor(&text, 20);
    if tokens.len() != 2 {
        return fss.fail(ctx, E_BADARG);
    }
    let Some(subproto) = find_negotiable(&tokens[0]) else {
        return fss.fail(ctx, E_NEGOTIATION);
    };
    let mut attr = fss.attr.clone();
    attr.del("proto");
    let qattr = AttrList::parse(&format!(
        "proto={} dom={} role=server",
        quote(&tokens[0]),
        quote(&tokens[1])
    ));
    let q = KeyQuery {
        sysuser: None,
        attr0: &attr,
        attr1: &qattr,
        noconf: false,
        skip: 0,
        usedisabled: false,
    };
    let key = match ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q) {
        FindKeyResult::Found(k) => k,
        FindKeyResult::Confirm => return RpcOutcome::Confirm,
        FindKeyResult::NeedKey { err, .. } | FindKeyResult::Failure(err) => {
            *ctx.last_err = err;
            return fss.fail(ctx, E_NEGOTIATION);
        }
    };

    let mut ps = match fss.ps.take() {
        Some(ProtoState::P9Any(s)) => s,
        other => {
            fss.ps = other;
            return fss.phase_error("write");
        }
    };
    ps.subproto = Some(subproto);
    let mut sub = setup_subfss(fss, subproto, &key);
    let init_ret = proto_init(subproto, &mut sub, ctx);
    if matches!(init_ret, RpcOutcome::Ok) {
        fss.phase = Phase::Proto(if ps.version == 1 { S_RELAY } else { S_HAVE_OK });
    }
    let out = pass_ret(fss, &mut sub, init_ret);
    ps.subfss = Some(sub);
    fss.ps = Some(ProtoState::P9Any(ps));
    out
}
