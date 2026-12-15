//! `pass` protocol (`factotum/pass.c`): returns `"<q(user)> <q(pass)>"`
//! from a matching keyring entry.

use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::env::Env;
use crate::keyring::{FindKeyResult, Key, KeyQuery, zeroize_string};
use crate::proto::{ProtoKind, ProtoState};
use crate::rpc::{CoreCtx, FsState, Phase, RpcOutcome};

const HAVE_PASS: u8 = 0;

#[derive(Debug)]
pub struct PassState {
    key: Key,
}

pub fn phase_name(_phase: u8) -> Option<&'static str> {
    // Harvey's `pass.c:21-43` defines `phasenames[HavePass]` but never assigns
    // `fss->phasename` or `fss->maxphase` in `passinit`, so `phasename()`
    // formats phase 0 as `"0"`.
    None
}

pub fn init<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>) -> RpcOutcome {
    let prompt = AttrList::parse(ProtoKind::Pass.key_prompt());
    let q = KeyQuery {
        sysuser: Some(&fss.sysuser),
        attr0: &fss.attr,
        attr1: &prompt,
        noconf: false,
        skip: 0,
        usedisabled: false,
    };
    match ctx.ring.find_key(ctx.owner, ctx.askforkeys, &q) {
        FindKeyResult::Found(key) => {
            fss.attr.set_attrs(&key.attr);
            fss.ps = Some(ProtoState::Pass(PassState { key }));
            fss.phase = Phase::Proto(HAVE_PASS);
            RpcOutcome::Ok
        }
        FindKeyResult::Confirm => RpcOutcome::Confirm,
        FindKeyResult::NeedKey { keyinfo, err } => {
            *ctx.last_err = err;
            fss.keyinfo = keyinfo;
            RpcOutcome::NeedKey
        }
        FindKeyResult::Failure(err) => fss.fail(ctx, &err),
    }
}

pub fn read(fss: &mut FsState, out: &mut [u8]) -> RpcOutcome {
    if fss.phase != Phase::Proto(HAVE_PASS) {
        return fss.phase_error("read");
    }
    let Some(ProtoState::Pass(state)) = fss.ps.as_ref() else {
        return fss.phase_error("read");
    };
    let Some(user) = state.key.attr.find_val("user") else {
        fss.err = "passread cannot happen".to_string();
        return RpcOutcome::Failure;
    };
    let Some(pass) = state.key.privattr.find_val("!password") else {
        fss.err = "passread cannot happen".to_string();
        return RpcOutcome::Failure;
    };
    let mut formatted = format!("{} {}", quote(user), quote(pass));
    // Match Harvey `char buf[500]; snprint(buf, sizeof buf, ...)` cap.
    if formatted.len() > 499 {
        let mut end = 499;
        while end > 0 && !formatted.is_char_boundary(end) {
            end -= 1;
        }
        formatted.truncate(end);
    }
    let bytes = formatted.as_bytes();
    let len = bytes.len();
    if len > out.len() {
        zeroize_string(&mut formatted);
        return RpcOutcome::Toosmall(len);
    }
    out[..len].copy_from_slice(bytes);
    zeroize_string(&mut formatted);
    RpcOutcome::OkBytes(len)
}

pub fn write(fss: &mut FsState) -> RpcOutcome {
    fss.phase_error("write")
}
