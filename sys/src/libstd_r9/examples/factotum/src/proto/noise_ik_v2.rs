//! Opt-in `start2` adapter. Only a local profile selector crosses the RPC file.

use std::sync::{Mutex, Weak};

use crypto::noise_ik::v2::{self, Client, Decision, Error, Outcome, Request, Secret, Server};

use crate::env::Env;
use crate::rpc::{
    CoreCtx, Protocol, SegmentRole,
    segments::{self, Kind},
};

const REFUSED: &str = "certified noise_ik refused";
mod resident;
pub use resident::{DestinationGrant, Resident};
const _: () = assert!(v2::MAX_MSG1 == segments::MAX_MSG1 && v2::MAX_MSG2 == segments::MAX_MSG2);

/// An authorized local selection, with updates and logout serialized against completion.
pub trait Profile: Send + 'static {
    fn now_unix(&self) -> u64;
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
    let (kind, len) = match credential {
        Some(bytes) => (Kind::ServerDone, 80 + outcome.grant().len() + bytes.len()),
        None => (Kind::ClientDone, 80),
    };
    kind.check(len)?;
    let mut body = Vec::new();
    body.try_reserve_exact(len).map_err(|_| REFUSED)?;
    body.extend_from_slice(&*outcome.session_secret);
    body.extend_from_slice(outcome.token());
    body.extend_from_slice(&outcome.peer_node_id());
    if let Some(bytes) = credential {
        body.extend_from_slice(outcome.grant());
        body.extend_from_slice(bytes);
    }
    Ok(body)
}

/// Install via `FactotumFs::with_noise_v2` or `rpc::local_noise_v2`.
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
            let mut salt = v2::Salt::new([0; 8]);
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

#[cfg(test)]
mod tests;
