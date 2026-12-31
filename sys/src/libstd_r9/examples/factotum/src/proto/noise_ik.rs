//! Canonical certified `proto=noise_ik` segmented RPC. Only the local
//! protected profile selector crosses the RPC file.

use std::sync::{Mutex, Weak};

use crypto::identity::ParsedCredential;
use crypto::noise_ik::{self, Client, Decision, Error, Outcome, Request, Secret, Server};

use crate::env::Env;
use crate::rpc::{
    CoreCtx, Protocol, SegmentRole,
    segments::{self, Kind},
};

const REFUSED: &str = "certified noise_ik refused";
mod resident;
pub use resident::{DestinationGrant, Resident};
const _: () = assert!(
    noise_ik::MAX_MSG1 == segments::MAX_MSG1 && noise_ik::MAX_MSG2 == segments::MAX_MSG2
);

/// An authorized local selection, with updates and logout serialized against completion.
pub trait Profile: Send + 'static {
    fn now_unix(&self) -> u64;
    /// The local authenticated node id from the profile's pinned credential.
    fn local_node_id(&self) -> Result<[u8; 16], String>;
    fn client(&self) -> Option<Client<'_>>;
    fn server(&self) -> Option<Server<'_>>;
    fn authorize<'a>(&self, request: Request<'a>) -> Result<Decision<'a>, Error>;
}

pub trait Provider: Env {
    type Profile: Profile;

    /// Check local caller and role access. Invalidate the selection on logout or replacement.
    fn select(
        &self,
        user: &str,
        role: SegmentRole,
        name: &str,
    ) -> Option<Weak<Mutex<Self::Profile>>>;

    /// Fill all bytes from a secure source, or fail. No clock-based fallback.
    fn random(&mut self, bytes: &mut [u8]) -> Result<(), String>;
}

fn secret(env: &mut impl Provider) -> Result<Secret, String> {
    let mut value = Secret::new([0; 32]);
    env.random(&mut value[..])?;
    if *value == [0; 32] {
        return Err(REFUSED.into());
    }
    Ok(value)
}

fn done(outcome: &Outcome, credential: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let (kind, grant, credential_len) = match credential {
        Some(bytes) => (
            Kind::ServerDone,
            outcome.grant().len(),
            bytes.len(),
        ),
        None => (Kind::ClientDone, 0, 0),
    };
    let len = 80usize.checked_add(grant).and_then(|n| n.checked_add(credential_len)).ok_or(REFUSED)?;
    kind.check(len)?;
    let mut body = Vec::new();
    body.try_reserve_exact(len).map_err(|_| REFUSED)?;
    let node = outcome.peer_node_id();
    if *outcome.session_secret == [0; 32]
        || *outcome.token() == [0; 32]
        || node == [0; 16]
    {
        return Err(REFUSED.into());
    }
    body.extend_from_slice(&*outcome.session_secret);
    body.extend_from_slice(outcome.token());
    body.extend_from_slice(&node);
    if let Some(bytes) = credential {
        if ParsedCredential::from_bytes(bytes).is_err() {
            return Err(REFUSED.into());
        }
        body.extend_from_slice(outcome.grant());
        body.extend_from_slice(bytes);
        segments::server_done(&body)?;
    }
    Ok(body)
}

/// Return the authenticated local node id for one selected profile without
/// changing the profile or starting a handshake.
pub fn local_node<E: Provider>(
    ctx: &mut CoreCtx<'_, E>,
    user: &str,
    params: &str,
) -> Result<[u8; 16], String> {
    let mut role = None;
    let mut name = None;
    for field in params.split_whitespace() {
        if let Some(value) = field.strip_prefix("role=") {
            if role.is_some() {
                return Err(REFUSED.into());
            }
            role = Some(match value {
                "client" => SegmentRole::Client,
                "server" => SegmentRole::Server,
                _ => return Err(REFUSED.into()),
            });
        } else if let Some(value) = field.strip_prefix("profile=") {
            if name.is_some() {
                return Err(REFUSED.into());
            }
            name = Some(value);
        } else {
            return Err(REFUSED.into());
        }
    }
    let role = role.ok_or(REFUSED)?;
    let name = name.ok_or(REFUSED)?;
    if user.is_empty()
        || user != ctx.owner
        || !(1..=64).contains(&name.len())
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(REFUSED.into());
    }
    let selected = ctx.env.select(user, role, name).ok_or(REFUSED)?;
    let live = selected.upgrade().ok_or(REFUSED)?;
    let profile = live.lock().map_err(|_| REFUSED)?;
    profile.local_node_id()
}

/// Install via `FactotumFs::with_noise` or `rpc::local_noise`.
pub fn start<E: Provider>(
    ctx: &mut CoreCtx<'_, E>,
    user: &str,
    role: SegmentRole,
    params: &str,
) -> Result<Protocol, String> {
    let name = params.strip_prefix("profile=").ok_or(REFUSED)?;
    if user.is_empty()
        || user != ctx.owner
        || !(1..=64).contains(&name.len())
        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(REFUSED.into());
    }
    let selected = ctx.env.select(user, role, name).ok_or(REFUSED)?;
    let ephemeral = secret(ctx.env)?;
    match role {
        SegmentRole::Client => {
            let mut salt = noise_ik::Salt::new([0; 8]);
            ctx.env.random(&mut salt[..])?;
            let (pending, msg1) = {
                let live = selected.upgrade().ok_or(REFUSED)?;
                let profile = live.lock().map_err(|_| REFUSED)?;
                profile
                    .client()
                    .ok_or(REFUSED)?
                    .start(profile.now_unix(), ephemeral, salt)
                    .map_err(|_| REFUSED)?
            };
            Ok(Protocol::Client {
                msg1,
                finish: Box::new(move |msg2| {
                    let live = selected.upgrade().ok_or(REFUSED)?;
                    let profile = live.lock().map_err(|_| REFUSED)?;
                    let client = profile.client().ok_or(REFUSED)?;
                    let outcome =
                        pending.finish(&client, profile.now_unix(), msg2).map_err(|_| REFUSED)?;
                    done(&outcome, None)
                }),
            })
        }
        SegmentRole::Server => {
            let token_key = secret(ctx.env)?;
            Ok(Protocol::Server(Box::new(move |msg1| {
                let live = selected.upgrade().ok_or(REFUSED)?;
                let profile = live.lock().map_err(|_| REFUSED)?;
                let server = profile.server().ok_or(REFUSED)?;
                let (msg2, result) = server
                    .respond(profile.now_unix(), ephemeral, token_key, msg1, |request| {
                        profile.authorize(request)
                    })
                    .map_err(|_| REFUSED)?;
                Ok((msg2, done(&result.outcome, Some(result.peer_credential()))?))
            })))
        }
    }
}

pub(crate) fn find_key<E: Env>(
    ctx: &CoreCtx<'_, E>,
    proto: crate::proto::ProtoKind,
    dom: &str,
    extra: &str,
) -> Option<crate::keyring::Key> {
    let mut mut_line =
        format!("proto={} dom={}", proto.name(), r9_cmdlib::quote(dom));
    if !extra.is_empty() {
        mut_line.push(' ');
        mut_line.push_str(extra);
    }
    let pat = crate::attr::AttrList::parse(&mut_line);
    let empty = crate::attr::AttrList::new();
    match ctx.ring.find_key(
        ctx.owner,
        false,
        &crate::keyring::KeyQuery {
            sysuser: None,
            attr0: &pat,
            attr1: &empty,
            noconf: false,
            skip: 0,
            usedisabled: false,
        },
    ) {
        crate::keyring::FindKeyResult::Found(key) => Some(key),
        _ => None,
    }
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
    }
    Some(out)
}

pub(crate) fn hex32(s: Option<&str>) -> Option<[u8; 32]> {
    let bytes = unhex(s?)?;
    (bytes.len() == 32).then(|| bytes.try_into().ok()).flatten()
}

#[cfg(test)]
mod tests;
