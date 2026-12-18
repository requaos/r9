//! `p9sk1` — Plan 9 secret-key mutual authentication (`factotum/p9sk1.c`).
//!
//! Client flow: `CHaveChal` (read 8 B) -> `CNeedTreq` (write 141 B, fetch
//! tickets from `authsrv` or `mkserverticket` fallback) -> `CHaveTicket`
//! (read 72 + 13 B) -> `CNeedAuth` (write 13 B) -> `Established` (`haveai`).
//!
//! Server flow: `SNeedChal` (write 8 B) -> `SHaveTreq` (read 141 B) ->
//! `SNeedTicket` (write 72 + 13 B) -> `SHaveAuth` (read 13 B) ->
//! `Established` (`haveai`).

use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::des::{self, DES_KEY_LEN};
use crate::env::Env;
use crate::keyring::{FindKeyResult, Key, KeyQuery, zeroize_bytes};
use crate::proto::{E_ASPROTO, E_BADKEY, ProtoKind, ProtoState, is_client, mesh_dom_refusal};
use crate::rpc::{CoreCtx, FsState, Phase, RpcOutcome};
use crate::wire::{
    ANAMELEN, AUTH_AC, AUTH_AS, AUTH_TC, AUTH_TREQ, AUTH_TS, AUTHENTLEN, AuthInfo, Authenticator,
    CHALLEN, DOMLEN, TICKETLEN, TICKREQLEN, Ticket, Ticketreq,
};

const C_HAVE_CHAL: u8 = 0;
const C_NEED_TREQ: u8 = 1;
const C_HAVE_TICKET: u8 = 2;
const C_NEED_AUTH: u8 = 3;
const S_NEED_CHAL: u8 = 4;
const S_HAVE_TREQ: u8 = 5;
const S_NEED_TICKET: u8 = 6;
const S_HAVE_AUTH: u8 = 7;

#[derive(Debug)]
pub struct P9Sk1State {
    key: Option<Key>,
    ticket: Option<Ticket>,
    tr: Ticketreq,
    cchal: [u8; CHALLEN],
    tbuf: [u8; TICKETLEN + AUTHENTLEN],
    speakfor: bool,
}

impl Default for P9Sk1State {
    fn default() -> Self {
        Self {
            key: None,
            ticket: None,
            tr: Ticketreq {
                r#type: 0,
                authid: Vec::new(),
                authdom: Vec::new(),
                chal: [0u8; CHALLEN],
                hostid: Vec::new(),
                uid: Vec::new(),
            },
            cchal: [0u8; CHALLEN],
            tbuf: [0u8; TICKETLEN + AUTHENTLEN],
            speakfor: false,
        }
    }
}

impl Drop for P9Sk1State {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.cchal);
        zeroize_bytes(&mut self.tbuf);
    }
}

pub fn phase_name(phase: u8) -> Option<&'static str> {
    match phase {
        C_HAVE_CHAL => Some("CHaveChal"),
        C_NEED_TREQ => Some("CNeedTreq"),
        C_HAVE_TICKET => Some("CHaveTicket"),
        C_NEED_AUTH => Some("CNeedAuth"),
        S_NEED_CHAL => Some("SNeedChal"),
        S_HAVE_TREQ => Some("SHaveTreq"),
        S_NEED_TICKET => Some("SNeedTicket"),
        S_HAVE_AUTH => Some("SHaveAuth"),
        _ => None,
    }
}

fn truncate_field(s: &str, limit: usize) -> Vec<u8> {
    let bytes = s.as_bytes();
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end.min(limit.saturating_sub(1))].to_vec()
}

pub fn init<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>) -> RpcOutcome {
    let is_cli = match is_client(fss.attr.find_val("role")) {
        Ok(b) => b,
        Err(msg) => return fss.fail(ctx, &msg),
    };

    let mut s = P9Sk1State::default();
    if is_cli {
        ctx.env.fill_random(&mut s.cchal);
        fss.phase = Phase::Proto(C_HAVE_CHAL);
    } else {
        s.tr.r#type = AUTH_TREQ;
        let mut attr = fss.attr.clone();
        attr.set_str("proto=p9sk1");
        let query = AttrList::parse("user? dom?");
        let q = KeyQuery {
            sysuser: None,
            attr0: &attr,
            attr1: &query,
            noconf: false,
            skip: 0,
            usedisabled: false,
        };
        let key = match ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q) {
            FindKeyResult::Found(k) => k,
            FindKeyResult::Confirm => return RpcOutcome::Confirm,
            FindKeyResult::NeedKey { keyinfo, err } => {
                *ctx.last_err = err;
                fss.keyinfo = keyinfo;
                return RpcOutcome::NeedKey;
            }
            FindKeyResult::Failure(err) => return fss.fail(ctx, &err),
        };
        if let Some(dom) = key.attr.find_val("dom")
            && ctx.ring.is_mesh_dom(dom)
        {
            return fss.fail(ctx, &mesh_dom_refusal(dom));
        }
        s.tr.authid = truncate_field(key.attr.find_val("user").unwrap_or(""), ANAMELEN);
        s.tr.authdom = truncate_field(key.attr.find_val("dom").unwrap_or(""), DOMLEN);
        s.key = Some(key);
        ctx.env.fill_random(&mut s.tr.chal);
        fss.phase = Phase::Proto(S_NEED_CHAL);
    }
    fss.ps = Some(ProtoState::P9Sk1(s));
    RpcOutcome::Ok
}

pub fn read(fss: &mut FsState, out: &mut [u8]) -> RpcOutcome {
    let phase = fss.phase;
    match phase {
        Phase::Proto(C_HAVE_CHAL) => {
            if out.len() < CHALLEN {
                return RpcOutcome::Toosmall(CHALLEN);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_ref() else {
                return fss.phase_error("read");
            };
            out[..CHALLEN].copy_from_slice(&s.cchal);
            fss.phase = Phase::Proto(C_NEED_TREQ);
            RpcOutcome::OkBytes(CHALLEN)
        }
        Phase::Proto(S_HAVE_TREQ) => {
            if out.len() < TICKREQLEN {
                return RpcOutcome::Toosmall(TICKREQLEN);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_ref() else {
                return fss.phase_error("read");
            };
            let wire = s.tr.encode();
            out[..TICKREQLEN].copy_from_slice(&wire);
            fss.phase = Phase::Proto(S_NEED_TICKET);
            RpcOutcome::OkBytes(TICKREQLEN)
        }
        Phase::Proto(C_HAVE_TICKET) => {
            let need = TICKETLEN + AUTHENTLEN;
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_ref() else {
                return fss.phase_error("read");
            };
            out[..need].copy_from_slice(&s.tbuf);
            fss.phase = Phase::Proto(C_NEED_AUTH);
            RpcOutcome::OkBytes(need)
        }
        Phase::Proto(S_HAVE_AUTH) => {
            if out.len() < AUTHENTLEN {
                return RpcOutcome::Toosmall(AUTHENTLEN);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_ref() else {
                return fss.phase_error("read");
            };
            out[..AUTHENTLEN].copy_from_slice(&s.tbuf[TICKETLEN..TICKETLEN + AUTHENTLEN]);
            let Some(ticket) = s.ticket.as_ref() else {
                fss.err = E_ASPROTO.to_string();
                return RpcOutcome::Failure;
            };
            let secret = des::des56to64(&ticket.key).to_vec();
            fss.ai = Some(AuthInfo {
                cuid: ticket.cuid.clone(),
                suid: ticket.suid.clone(),
                cap: Vec::new(),
                secret,
            });
            fss.haveai = true;
            fss.phase = Phase::Established;
            RpcOutcome::OkBytes(AUTHENTLEN)
        }
        _ => fss.phase_error("read"),
    }
}

pub fn write<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, data: &[u8]) -> RpcOutcome {
    match fss.phase {
        Phase::Proto(S_NEED_CHAL) => {
            if data.len() < CHALLEN {
                return RpcOutcome::Toosmall(CHALLEN);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_mut() else {
                return fss.phase_error("write");
            };
            s.cchal.copy_from_slice(&data[..CHALLEN]);
            fss.phase = Phase::Proto(S_HAVE_TREQ);
            RpcOutcome::Ok
        }
        Phase::Proto(C_NEED_TREQ) => write_c_need_treq(fss, ctx, data),
        Phase::Proto(S_NEED_TICKET) => {
            let need = TICKETLEN + AUTHENTLEN;
            if data.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_mut() else {
                return fss.phase_error("write");
            };
            let Some(des_key) = s.key.as_ref().and_then(|k| k.des_key) else {
                return fss.fail(ctx, E_ASPROTO);
            };
            let t_wire: [u8; TICKETLEN] = data[..TICKETLEN].try_into().expect("checked length");
            let ticket = Ticket::decode(&t_wire, Some(&des_key));
            if ticket.num != AUTH_TS || ticket.chal != s.tr.chal {
                return fss.fail(ctx, E_ASPROTO);
            }
            let a_wire: [u8; AUTHENTLEN] =
                data[TICKETLEN..need].try_into().expect("checked length");
            let auth = Authenticator::decode(&a_wire, Some(&ticket.key));
            if auth.num != AUTH_AC || auth.chal != s.tr.chal || auth.id != 0 {
                return fss.fail(ctx, E_ASPROTO);
            }
            let srv_auth = Authenticator { num: AUTH_AS, chal: s.cchal, id: 0 };
            let srv_wire = srv_auth.encode(Some(&ticket.key));
            s.tbuf[TICKETLEN..need].copy_from_slice(&srv_wire);
            s.ticket = Some(ticket);
            fss.phase = Phase::Proto(S_HAVE_AUTH);
            RpcOutcome::Ok
        }
        Phase::Proto(C_NEED_AUTH) => {
            if data.len() < AUTHENTLEN {
                return RpcOutcome::Toosmall(AUTHENTLEN);
            }
            let Some(ProtoState::P9Sk1(s)) = fss.ps.as_ref() else {
                return fss.phase_error("write");
            };
            let Some(ticket) = s.ticket.as_ref() else {
                return fss.fail(ctx, E_ASPROTO);
            };
            let a_wire: [u8; AUTHENTLEN] = data[..AUTHENTLEN].try_into().expect("checked length");
            let auth = Authenticator::decode(&a_wire, Some(&ticket.key));
            if auth.num != AUTH_AS || auth.chal != s.cchal || auth.id != 0 {
                return fss.fail(ctx, E_ASPROTO);
            }
            let secret = des::des56to64(&ticket.key).to_vec();
            fss.ai = Some(AuthInfo {
                cuid: ticket.cuid.clone(),
                suid: ticket.suid.clone(),
                cap: Vec::new(),
                secret,
            });
            fss.haveai = true;
            fss.phase = Phase::Established;
            RpcOutcome::Ok
        }
        _ => fss.phase_error("write"),
    }
}

fn write_c_need_treq<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    data: &[u8],
) -> RpcOutcome {
    if data.len() < TICKREQLEN {
        return RpcOutcome::Toosmall(TICKREQLEN);
    }
    let wire: [u8; TICKREQLEN] = data[..TICKREQLEN].try_into().expect("checked length");
    let mut tr = Ticketreq::decode(&wire);
    let authdom_str = String::from_utf8_lossy(&tr.authdom).into_owned();
    // The server names the domain; a mesh one never reaches a ticket server
    // or the self-minted ticket.
    if ctx.ring.is_mesh_dom(&authdom_str) {
        return fss.fail(ctx, &mesh_dom_refusal(&authdom_str));
    }

    // Build key queries matching `p9sk1.c:219-256`.
    let mut attr = fss.attr.clone();
    attr.del("role");
    attr.del("user");
    attr.set_str("proto=p9sk1");
    let user = fss.attr.find_val("user").map(str::to_string);

    let sret = if user.is_none() || user.as_deref() == Some(fss.sysuser.as_str()) {
        let sf_q = AttrList::parse(&format!("role=speakfor dom={} user?", quote(&authdom_str)));
        let q = KeyQuery {
            sysuser: None,
            attr0: &attr,
            attr1: &sf_q,
            noconf: false,
            skip: 0,
            usedisabled: false,
        };
        Some(ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q))
    } else {
        None
    };

    if let Some(ref u) = user {
        attr.set_str(&format!("user={}", quote(u)));
    }
    let cli_q = AttrList::parse(&format!(
        "role=client dom={} {}",
        quote(&authdom_str),
        ProtoKind::P9Sk1.key_prompt()
    ));
    let q = KeyQuery {
        sysuser: Some(&fss.sysuser),
        attr0: &attr,
        attr1: &cli_q,
        noconf: false,
        skip: 0,
        usedisabled: false,
    };
    let ret = ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q);

    let (chosen_key, speakfor) = match (ret, sret) {
        (FindKeyResult::Found(k), _) => (k, false),
        (_, Some(FindKeyResult::Found(k))) => (k, true),
        (FindKeyResult::Confirm, _) | (_, Some(FindKeyResult::Confirm)) => {
            return RpcOutcome::Confirm;
        }
        (FindKeyResult::NeedKey { keyinfo, err }, _) => {
            *ctx.last_err = err;
            fss.keyinfo = keyinfo;
            return RpcOutcome::NeedKey;
        }
        (FindKeyResult::Failure(err), _) => return fss.fail(ctx, &err),
    };

    tr.r#type = AUTH_TREQ;
    let hostid_str = chosen_key.attr.find_val("user").unwrap_or("");
    tr.hostid = truncate_field(hostid_str, ANAMELEN);
    tr.uid = if speakfor { truncate_field(&fss.sysuser, ANAMELEN) } else { tr.hostid.clone() };
    let trbuf = tr.encode();

    let Some(des_key) = chosen_key.des_key else {
        return fss.fail(ctx, E_BADKEY);
    };

    let tbuf = match get_tickets(ctx, &chosen_key, &tr, &trbuf, &des_key) {
        Ok(b) => b,
        Err(err) => return fss.fail(ctx, &err),
    };

    let tc_wire: [u8; TICKETLEN] = tbuf[..TICKETLEN].try_into().expect("checked length");
    let ticket = Ticket::decode(&tc_wire, Some(&des_key));
    if ticket.num != AUTH_TC {
        let successes = ctx
            .ring
            .keys()
            .iter()
            .find(|k| k.id == chosen_key.id)
            .map_or(chosen_key.successes, |k| k.successes);
        if successes == 0 && !speakfor {
            ctx.ring.disable_key(chosen_key.id, ctx.sflag);
        }
        if ctx.askforkeys && !speakfor {
            fss.keyinfo = format!("{} {}", attr.fmt_attrs(), ProtoKind::P9Sk1.key_prompt());
            return RpcOutcome::NeedKey;
        }
        return fss.fail(ctx, E_BADKEY);
    }

    ctx.ring.record_success(chosen_key.id);

    let auth = Authenticator { num: AUTH_AC, chal: tr.chal, id: 0 };
    let auth_wire = auth.encode(Some(&ticket.key));

    let Some(ProtoState::P9Sk1(s)) = fss.ps.as_mut() else {
        return fss.phase_error("write");
    };
    s.key = Some(chosen_key);
    s.speakfor = speakfor;
    s.tr = tr;
    s.ticket = Some(ticket);
    s.tbuf[..TICKETLEN].copy_from_slice(&tbuf[TICKETLEN..2 * TICKETLEN]);
    s.tbuf[TICKETLEN..TICKETLEN + AUTHENTLEN].copy_from_slice(&auth_wire);
    fss.phase = Phase::Proto(C_HAVE_TICKET);
    RpcOutcome::Ok
}

fn get_tickets<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    key: &Key,
    tr: &Ticketreq,
    trbuf: &[u8; TICKREQLEN],
    des_key: &[u8; DES_KEY_LEN],
) -> Result<[u8; 2 * TICKETLEN], String> {
    let as_err = match key.attr.find_val("dom") {
        None => "auth key has no domain".to_string(),
        Some(dom) => match ctx.env.get_as_tickets(dom, trbuf) {
            Ok(tbuf) => return Ok(tbuf),
            Err(err) => err,
        },
    };
    // `mkserverticket` fallback (`p9sk1.c:432-454`): only when `authid == hostid`.
    if tr.authid == tr.hostid {
        let mut sess_key = [0u8; DES_KEY_LEN];
        ctx.env.fill_random(&mut sess_key);
        let mut t = Ticket {
            num: AUTH_TC,
            chal: tr.chal,
            cuid: tr.uid.clone(),
            suid: tr.uid.clone(),
            key: sess_key,
        };
        let mut tbuf = [0u8; 2 * TICKETLEN];
        tbuf[..TICKETLEN].copy_from_slice(&t.encode(Some(des_key)));
        t.num = AUTH_TS;
        tbuf[TICKETLEN..2 * TICKETLEN].copy_from_slice(&t.encode(Some(des_key)));
        return Ok(tbuf);
    }
    Err(as_err)
}
