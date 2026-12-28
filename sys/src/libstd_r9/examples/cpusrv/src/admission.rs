//! Canonical admission after the authenticated exchange. No conversion to a
//! legacy session or grant.

use crate::session::{EXPORT_ANAME, export_tree};
use crypto::identity::{CertificateRef, Domain, Gid, ParsedCredential, Principal};
use crypto::noise_ik as noise;
use meshsession::segmented::{Body, Rpc, user_result};
use r9_identity_store::{Checkpoint, Current, Source};
use zeroize::Zeroizing;

mod registry;
pub use registry::{Login, Registry};
pub mod listener;
mod live;
pub use listener::{ByteSession, Guards, Handshake, SessionGuard};
pub use live::{FileWatch, Live, Watch};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Service {
    Cpu,
    Import,
    Rexec,
}

impl Service {
    pub fn from_aname(aname: &str) -> Result<Self, String> {
        match aname {
            "/mnt/cpu" | "cpu" => Ok(Self::Cpu),
            EXPORT_ANAME => Ok(Self::Import),
            "rexec" => Ok(Self::Rexec),
            _ => Err("unknown service".into()),
        }
    }

    fn group(self) -> &'static str {
        match self {
            Self::Cpu | Self::Rexec => "cpu_access",
            Self::Import => "import",
        }
    }
}

/// Domain and floor are server configuration; epoch is the one sent in Rversion.
pub struct Request<'a> {
    pub domain: Domain,
    pub min_valid_epoch: u16,
    pub server_epoch: u16,
    pub service: Service,
    pub claimed_user: &'a str,
}

/// Obtain fresh witness and clock values for each call, before entering the store.
pub struct View<'a, S> {
    pub source: &'a S,
    pub witnessed: Checkpoint,
    pub now_unix: u64,
}

/// The immutable binding of one login. The frame is the entire canonical effective
/// R9IDSET\0, distinct from the grants retained in the credential.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Identity {
    pub origin: Principal,
    pub mapped: Principal,
    pub user: String,
    pub leaf: CertificateRef,
    pub authority: Option<CertificateRef>,
    pub service: Service,
    pub required_gid: Gid,
    pub effective_frame: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum State {
    Active,
    Detached,
    Closed,
}

pub struct Session {
    identity: Identity,
    credential: ParsedCredential,
    peer: [u8; 32],
    min_valid_epoch: u16,
    checkpoint: Checkpoint,
    state: State,
}

fn resolve(
    current: &Current<'_>,
    credential: &ParsedCredential,
    peer: &[u8; 32],
    min_valid_epoch: u16,
    service: Service,
) -> Result<Identity, String> {
    let groups = current
        .resolve_local(credential, peer, min_valid_epoch)
        .map_err(|_| "credential or policy refused")?;
    let (domain, effective) = groups.effective();
    let required_gid = current.group_id(service.group()).ok_or("missing service group")?;
    if !groups.contains(domain, required_gid) {
        return Err("service membership required".into());
    }
    let (leaf, authority) = groups.certificates();
    let len = effective.encoded_len().map_err(|_| "invalid effective set")?;
    let mut effective_frame = Vec::new();
    effective_frame.try_reserve_exact(len).map_err(|_| "effective set allocation")?;
    effective_frame.resize(len, 0);
    effective.encode_into(&mut effective_frame).map_err(|_| "invalid effective set")?;
    Ok(Identity {
        origin: groups.origin(),
        mapped: groups.mapped(),
        user: groups.user_name().to_owned(),
        leaf,
        authority,
        service,
        required_gid,
        effective_frame,
    })
}

impl<S: Source> View<'_, S> {
    fn decide<T>(&self, f: impl FnOnce(Current<'_>) -> Result<T, String>) -> Result<T, String> {
        self.source
            .with_current(self.witnessed, self.now_unix, |current| {
                if current.checkpoint() != self.witnessed {
                    return Err("wrong publication".into());
                }
                f(current)
            })
            .map_err(|_| "no current witnessed publication")?
    }

    /// Use in the local Factotum server's authorization callback, before Msg2 exists.
    pub fn authorize_noise<'a>(
        self,
        request: &Request<'_>,
        proof: noise::Request<'a>,
    ) -> Result<noise::Decision<'a>, noise::Error> {
        if request.domain != self.witnessed.crl.signer.domain
            || request.server_epoch != self.witnessed.crl.fields.current_epoch
            || proof.server_epoch() != request.server_epoch
            || proof.policy().domain != request.domain
            || proof.policy().provider_slot != 0
        {
            return Err(noise::Error::Denied);
        }
        self.decide(|current| {
            let peer = proof.peer();
            let groups = current
                .resolve_local(
                    peer.parsed(),
                    &peer.leaf().fields.static_x25519_pub,
                    request.min_valid_epoch,
                )
                .map_err(|_| "credential no longer admitted")?;
            if (!request.claimed_user.is_empty() && groups.user_name() != request.claimed_user)
                || !groups.allows_named(request.domain, request.service.group())
            {
                return Err("service not admitted".into());
            }
            proof
                .allow(
                    groups.origin(),
                    groups.certificates(),
                    groups.provider_slot(),
                    groups.policy_sequence(),
                    groups.effective(),
                )
                .map_err(|_| "wrong Noise policy binding".into())
        })
        .map_err(|_| noise::Error::Denied)
    }

    /// In-process boundary: `peer` is the static public key authenticated by Noise.
    pub fn admit(
        self,
        request: &Request<'_>,
        credential: ParsedCredential,
        peer: [u8; 32],
    ) -> Result<Session, String> {
        if request.domain != self.witnessed.crl.signer.domain
            || request.server_epoch != self.witnessed.crl.fields.current_epoch
        {
            return Err("wrong serving domain or epoch".into());
        }
        let identity = self.decide(|current| {
            resolve(&current, &credential, &peer, request.min_valid_epoch, request.service)
        })?;
        if !request.claimed_user.is_empty() && request.claimed_user != identity.user {
            return Err("wrong user".into());
        }
        Ok(Session {
            identity,
            credential,
            peer,
            min_valid_epoch: request.min_valid_epoch,
            checkpoint: self.witnessed,
            state: State::Active,
        })
    }
}

impl Session {
    /// For grant construction or accounting. A copied identity never authorizes I/O.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn state(&self) -> State {
        self.state
    }

    /// The authenticated peer static X25519 public key.
    pub fn peer(&self) -> [u8; 32] {
        self.peer
    }

    pub fn detach(&mut self) {
        if self.state == State::Active {
            self.state = State::Detached;
        }
    }

    /// Run on every publication change and freshness tick, even after detach.
    /// A failed decision is terminal; never rebind an existing login or its grant.
    pub fn recheck(&mut self, view: View<'_, impl Source>) -> Result<(), String> {
        let result = view.decide(|current| self.check_binding(&current));
        if result.is_err() {
            self.state = State::Closed;
        }
        result
    }

    fn check_binding(&mut self, current: &Current<'_>) -> Result<(), String> {
        if self.state == State::Closed {
            return Err("session closed".into());
        }
        let next = current.checkpoint();
        if next != self.checkpoint {
            next.check_successor(self.checkpoint).map_err(|_| "publication rollback")?;
        }
        // Recompute the unified-policy binding on every check, not only on a
        // publication change: guards are the revocation linearization point.
        let identity = resolve(
            current,
            &self.credential,
            &self.peer,
            self.min_valid_epoch,
            self.identity.service,
        )?;
        if identity != self.identity {
            return Err("session binding changed".into());
        }
        self.checkpoint = next;
        Ok(())
    }

    /// Dispatch only as this login's exact mapped user on the admitted service.
    pub fn authorize(
        &mut self,
        view: View<'_, impl Source>,
        service: Service,
        user: &str,
    ) -> Result<&Identity, String> {
        self.recheck(view)?;
        self.require_active(service, user)
    }

    fn require_active(&self, service: Service, user: &str) -> Result<&Identity, String> {
        if self.state != State::Active
            || self.identity.service != service
            || self.identity.user != user
        {
            return Err("session mismatch".into());
        }
        Ok(&self.identity)
    }

    pub fn import_tree(
        &mut self,
        view: View<'_, impl Source>,
        user: &str,
        aname: &str,
    ) -> Result<String, String> {
        self.authorize(view, Service::Import, user)?;
        export_tree(aname)
    }
}

pub struct Accepted {
    pub session: Session,
    pub session_secret: Zeroizing<[u8; 32]>,
    pub cap_token: Zeroizing<[u8; 32]>,
}

/// Fail closed before a zero or inconsistent peer/session secret material is
/// published to a CPU, import, or rexec connection.
pub(crate) fn validate_session_material(
    session_secret: &[u8; 32],
    cap_token: &[u8; 32],
    peer: &[u8; 32],
    peer_node: &[u8; 16],
) -> Result<(), String> {
    if *session_secret == [0; 32]
        || *cap_token == [0; 32]
        || *peer == [0; 32]
        || *peer_node == [0; 16]
        || noise::node_id_from_pubkey(peer) != *peer_node
    {
        return Err("invalid Factotum session material".into());
    }
    Ok(())
}

/// Callback for `Exchange::auth_server`. Complete the trusted local RPC before
/// acquiring a publication, then release all locks before the first Msg2 byte.
pub fn respond<'a, S: Source + 'a>(
    msg1: &Body,
    rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    params: &str,
    request: &Request<'_>,
    current: impl FnOnce() -> Result<View<'a, S>, String>,
) -> Result<(Body, Accepted), String> {
    let (msg2, done) = rpc.server(params, msg1)?;
    let result = user_result(&done)?;
    if result.serving != request.domain
        || result.epoch != request.server_epoch
        || msg2.len() != 64 + 144 + result.effective_frame.len()
        || result.identity.serving_domain != request.domain
        || result.identity.server_epoch != request.server_epoch
    {
        return Err("wrong Factotum grant domain, epoch or length".into());
    }
    // Factotum verified possession; user_result checked its full identity.
    let peer = result.credential.leaf().fields.static_x25519_pub;
    let peer_node = result.identity.peer_node_id.0;
    validate_session_material(result.session_secret, result.cap_token, &peer, &peer_node)?;
    let session = current()?.admit(request, result.credential, peer)?;
    if result.effective_frame != session.identity.effective_frame {
        return Err("wrong Factotum effective groups".into());
    }
    Ok((
        msg2,
        Accepted {
            session,
            session_secret: Zeroizing::new(*result.session_secret),
            cap_token: Zeroizing::new(*result.cap_token),
        },
    ))
}
