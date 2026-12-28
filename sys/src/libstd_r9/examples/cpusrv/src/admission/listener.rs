//! Certified CPU/import listener. One isolated service account per profile.

use super::{Accepted, FileWatch, Identity, Request, Service, Session, View, Watch, respond};
use crate::pump::{Admit, Hangup};
use crate::sealed_session::CloneState;
use crate::session::{Checks, Duplex, Running, SessionOs, export_tree, finish_cpu, finish_export};
use crypto::identity::{
    CertificateRef, Domain, GROUP_LIMITS, MAX_CREDENTIAL_LEN, MAX_CRL_LEN, ParsedCredential,
    Principal, Subject, Uid, directory,
};
use crypto::lane::Direction;
use crypto::noise_ik::node_id_from_pubkey;
use meshsession::segmented::{Exchange, Rpc, terminal};
use r9_identity_store::{Authorized, Checkpoint, Pair, PolicyLimits, Publication, verify_receipt};
use r9term_proto::handshake::{ReverseTermSession, TerminalIdentity};
use r9term_proto::mux::SealedAeadMux;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const LIMITS: PolicyLimits =
    PolicyLimits { image_bytes: 16 << 20, referenced_bytes: 64 << 20, sets: GROUP_LIMITS };

#[derive(Clone)]
pub struct Profile {
    pub publication: PathBuf,
    pub receipt: PathBuf,
    pub witness_key: [u8; 32],
    pub node_digest: [u8; 32],
    pub domain: Domain,
    pub user: String,
    pub uid: Uid,
    pub name: String,
    pub service: Service,
    pub export_root: Option<String>,
    pub epoch_floor: u16,
}

fn read(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| "publication unavailable")?;
    if bytes.is_empty() || bytes.len() > limit {
        return Err("invalid publication size".into());
    }
    Ok(bytes)
}

impl Profile {
    fn current(&self) -> Result<(Checkpoint, u64), String> {
        let (receipt, now) = FileWatch(self.receipt.clone()).read()?;
        let ack = verify_receipt(&receipt, &self.witness_key)
            .map_err(|_| "invalid publication receipt")?;
        if ack.crl.signer.domain != self.domain || ack.crl.fields.current_epoch < self.epoch_floor {
            return Err("service domain or epoch mismatch".into());
        }
        Ok((ack, now))
    }

    fn with_view<T>(
        &self,
        ack: Checkpoint,
        now: u64,
        decide: impl FnOnce(View<'_, Authorized<'_>>) -> Result<T, String>,
    ) -> Result<T, String> {
        let load = |name: &str, max| read(&self.publication.join(name), max);
        let pins = [ack.crl.signer];
        let pair = Pair {
            users: &load("users", directory::MAX_BODY)?,
            signature: &load("users.sig", directory::HEADER_LEN)?,
            policy: &load("policy", LIMITS.image_bytes)?,
        };
        let list = Publication {
            crl: &load("current.crl", MAX_CRL_LEN)?,
            published_unix: ack.crl.published_unix,
        };
        let source = Authorized::verify(&pins, LIMITS, ack, pair, list, now)
            .map_err(|_| "invalid witnessed publication")?;
        let bytes = load("node.cred", MAX_CREDENTIAL_LEN)?;
        if crypto::mac::blake3_hash(&bytes) != self.node_digest {
            return Err("wrong node credential".into());
        }
        let node =
            ParsedCredential::from_bytes(&bytes).map_err(|_| "invalid service credential")?;
        let view = View { source: &source, witnessed: ack, now_unix: now };
        if node.leaf().fields.subject != Subject::Node {
            return Err("service node required".into());
        }
        super::live::check_local(&view, &node)?;
        decide(view)
    }

    fn validate_config(&self) -> Result<(), String> {
        terminal::profile(&self.name)?;
        if matches!(self.user.as_str(), "" | "none" | "root")
            || self.epoch_floor == 0
            || self.user.chars().any(|c| c.is_control() || c.is_whitespace() || c == '/')
        {
            return Err("a dedicated mapped service account is required".into());
        }
        match (&self.service, &self.export_root) {
            (Service::Cpu | Service::Rexec, None) => Ok(()),
            (Service::Import, Some(path))
                if path.starts_with('/')
                    && path != "/"
                    && !path.contains('\0')
                    && export_tree(&format!("/mnt/export{path}"))? == *path =>
            {
                Ok(())
            }
            _ => Err("invalid service/export root".into()),
        }
    }

    pub fn preflight(&self, local_user: &str) -> Result<(), String> {
        self.validate_config()?;
        if self.user != local_user {
            return Err("a dedicated mapped service account is required".into());
        }
        let (ack, now) = self.current()?;
        self.with_view(ack, now, |_| Ok(()))
    }

    fn handshake(
        &self,
        stream: &mut (impl Read + Write),
        rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
        options: &Handshake,
    ) -> Result<Handshaken, String> {
        options.check()?;
        let exchange = match &options.interrupt {
            Some(interrupt) => Exchange::interruptible(
                stream,
                options.deadline,
                &options.cancel,
                interrupt.clone(),
            ),
            None => Exchange::with_cancel(stream, options.deadline, &options.cancel),
        };
        let params = terminal::profile(&self.name)?;
        let ((accepted, ack, now), transcript) = exchange.raw_server(|service, user, msg1| {
            options.check()?;
            if Service::from_aname(service)? != self.service || user != self.user {
                return Err("wrong service or user".into());
            }
            let (before, t) = self.current()?;
            let request = Request {
                domain: self.domain,
                min_valid_epoch: self.epoch_floor,
                server_epoch: before.crl.fields.current_epoch,
                service: self.service,
                claimed_user: user,
            };
            let (msg2, accepted) = self
                .with_view(before, t, |view| respond(msg1, rpc, &params, &request, || Ok(view)))?;
            options.check()?;
            let (ack, now) = self.current()?;
            let identity = accepted.session.identity();
            if ack != before
                || now < t
                || identity.mapped != Principal::User(self.domain, self.uid)
                || identity.user != self.user
            {
                return Err("service mapping refused".into());
            }
            Ok((msg2, (accepted, ack, now)))
        })?;
        options.check()?;
        let Accepted { session, session_secret, cap_token } = accepted;
        super::validate_session_material(
            &session_secret,
            &cap_token,
            &session.peer,
            &node_id_from_pubkey(&session.peer),
        )?;
        Ok(Handshaken { session, session_secret, cap_token, ack, now, transcript })
    }

    pub fn accept(
        &self,
        stream: &mut (impl Read + Write),
        rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    ) -> Result<Connection, String> {
        let options = Handshake::timeout(Duration::from_secs(60));
        let hs = self.handshake(stream, rpc, &options)?;
        let peer = node_id_from_pubkey(&hs.session.peer);
        let checks = checks(self.clone(), hs.session, hs.ack, hs.now);
        if !(checks.admit)() {
            return Err("revoked before attach".into());
        }
        Ok(Connection {
            profile: self.clone(),
            checks,
            peer,
            transcript: hs.transcript,
            session_secret: hs.session_secret,
            cap_token: hs.cap_token,
            epoch: hs.ack.crl.fields.current_epoch,
            now: hs.now,
        })
    }

    /// Generic authenticated byte-session handoff for services that do not use
    /// the CPU clone or import 9P pump. The configured account, authenticated
    /// directory/mapped identity, process account hook, and exact Factotum
    /// effective frame all must agree before a session is released.
    pub fn accept_byte_session(
        &self,
        stream: &mut (impl Read + Write),
        rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
        options: &Handshake,
        current_account: impl FnOnce() -> Result<String, String>,
    ) -> Result<ByteSession, String> {
        self.validate_config()?;
        let current = current_account().map_err(|_| "current account unavailable".to_string())?;
        if current != self.user {
            return Err("service owner mismatch".into());
        }
        let hs = self.handshake(stream, rpc, options)?;
        let identity = hs.session.identity().clone();
        let peer = hs.session.peer;
        let epoch = hs.ack.crl.fields.current_epoch;
        let guards = Guards::new(self.clone(), hs.session, hs.ack, hs.now);
        guards.require()?;
        Ok(ByteSession {
            identity,
            peer,
            peer_node: node_id_from_pubkey(&peer),
            session_secret: hs.session_secret,
            cap_token: hs.cap_token,
            epoch,
            msize: terminal::MSIZE,
            transcript: hs.transcript,
            guards,
        })
    }
}

struct Handshaken {
    session: Session,
    session_secret: zeroize::Zeroizing<[u8; 32]>,
    cap_token: zeroize::Zeroizing<[u8; 32]>,
    ack: Checkpoint,
    now: u64,
    transcript: [u8; 32],
}

/// Handshake deadline, cancellation token, and optional watchdog interrupt.
pub type Handshake = meshsession::segmented::Options;

#[derive(Clone)]
pub struct Guards {
    admit: Admit,
}

impl Guards {
    fn new(profile: Profile, session: Session, ack: Checkpoint, now: u64) -> Self {
        let state = Mutex::new(Some(GuardState { session, observed: ack, now }));
        let admit: Admit = Arc::new(move || {
            let Ok(mut slot) = state.lock() else { return false };
            let Some(mut guard) = slot.take() else { return false };
            let result = (|| -> Result<(), String> {
                let (next, now) = profile.current()?;
                if now < guard.now {
                    return Err("clock rollback".into());
                }
                if next != guard.observed {
                    next.check_successor(guard.observed)
                        .map_err(|_| "publication rollback".to_string())?;
                }
                profile.with_view(next, now, |view| guard.session.recheck(view))?;
                guard.observed = next;
                guard.now = now;
                Ok(())
            })();
            if result.is_ok() {
                *slot = Some(guard);
            }
            result.is_ok()
        });
        Self { admit }
    }

    /// Per-packet/per-effect check. Re-verifies the witnessed receipt, policy,
    /// CRL freshness, and this session's unified-policy binding. A failure is
    /// terminal; a [`SessionGuard`] or idle watch invokes the close hook.
    pub fn check(&self) -> bool {
        (self.admit)()
    }

    pub fn require(&self) -> Result<(), String> {
        if self.check() { Ok(()) } else { Err("session revoked".into()) }
    }

    /// Idle guard factory: polls the same witnessed-publication check and calls
    /// `close` once on revocation, wrong publication, rollback, or identity change.
    pub fn watch(&self, close: Hangup) -> meshsession::crl::Watch {
        self.watch_every(Duration::from_secs(1), close)
    }

    pub fn watch_every(&self, every: Duration, close: Hangup) -> meshsession::crl::Watch {
        let guards = self.clone();
        meshsession::crl::watch_check(every, move || guards.check(), move || (close)())
    }

    /// Pair the per-packet check and idle watch with one close callback.
    pub fn guard(&self, close: Hangup) -> SessionGuard {
        SessionGuard { guards: self.clone(), close }
    }

    pub(crate) fn checks(&self) -> Checks {
        let guards = self.clone();
        Checks { admit: Arc::clone(&self.admit), watch: Box::new(move |close| guards.watch(close)) }
    }
}

struct GuardState {
    session: Session,
    observed: Checkpoint,
    now: u64,
}

/// A per-packet guard and idle-watch factory sharing one channel close hook.
pub struct SessionGuard {
    guards: Guards,
    close: Hangup,
}

impl SessionGuard {
    pub fn check(&self) -> bool {
        if self.guards.check() {
            true
        } else {
            (self.close)();
            false
        }
    }

    pub fn require(&self) -> Result<(), String> {
        if self.check() { Ok(()) } else { Err("session revoked".into()) }
    }

    pub fn watch(&self) -> meshsession::crl::Watch {
        self.watch_every(Duration::from_secs(1))
    }

    pub fn watch_every(&self, every: Duration) -> meshsession::crl::Watch {
        self.guards.watch_every(every, Arc::clone(&self.close))
    }
}

/// Result of the generic canonical raw server exchange. It carries the full
/// authenticated identity, sealed-I/O prerequisites, and the mandatory
/// per-packet/idle witnessed-publication guard handoff.
pub struct ByteSession {
    pub identity: Identity,
    /// Authenticated peer static X25519 public key.
    pub peer: [u8; 32],
    /// Authenticated peer mesh node id.
    pub peer_node: [u8; 16],
    pub session_secret: zeroize::Zeroizing<[u8; 32]>,
    pub cap_token: zeroize::Zeroizing<[u8; 32]>,
    pub epoch: u16,
    pub msize: u32,
    pub transcript: [u8; 32],
    guards: Guards,
}

impl ByteSession {
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    pub fn effective_frame(&self) -> &[u8] {
        &self.identity.effective_frame
    }

    pub fn leaf(&self) -> CertificateRef {
        self.identity.leaf
    }

    pub fn parent(&self) -> Option<CertificateRef> {
        self.identity.authority
    }

    pub fn peer(&self) -> [u8; 32] {
        self.peer
    }

    pub fn peer_node(&self) -> [u8; 16] {
        self.peer_node
    }

    pub fn guards(&self) -> Guards {
        self.guards.clone()
    }

    pub fn guard(&self, close: Hangup) -> SessionGuard {
        self.guards.guard(close)
    }

    pub fn check(&self) -> bool {
        self.guards.check()
    }

    pub fn watch(&self, close: Hangup) -> meshsession::crl::Watch {
        self.guards.watch(close)
    }
}

fn checks(profile: Profile, session: Session, ack: Checkpoint, now: u64) -> Checks {
    Guards::new(profile, session, ack, now).checks()
}

pub struct Connection {
    profile: Profile,
    checks: Checks,
    peer: [u8; 16],
    transcript: [u8; 32],
    session_secret: zeroize::Zeroizing<[u8; 32]>,
    cap_token: zeroize::Zeroizing<[u8; 32]>,
    epoch: u16,
    now: u64,
}

impl Connection {
    pub fn start(self, mut conn: Duplex, os: &mut impl SessionOs) -> Result<Running, String> {
        if os.current_user() != self.profile.user || !(self.checks.admit)() {
            return Err("service owner mismatch".into());
        }
        match self.profile.service {
            Service::Cpu => {
                let clone = CloneState::new(
                    self.session_secret,
                    self.transcript,
                    terminal::MSIZE,
                    self.profile.user,
                    self.cap_token,
                    self.profile.uid.get(),
                    self.peer,
                    self.epoch,
                );
                let cut = clone
                    .run(&mut conn, self.now, (), || (self.checks.admit)())
                    .map_err(|e| format!("clone: {e:?}"))?;
                finish_cpu(conn, cut, self.checks, os)
            }
            Service::Import => {
                let mux = SealedAeadMux::bootstrap(
                    &self.session_secret,
                    &self.transcript,
                    Direction::ServerToClient,
                    Direction::ClientToServer,
                    terminal::MSIZE,
                    false,
                );
                let session = ReverseTermSession {
                    mux,
                    cpu_session_id: 0,
                    server_epoch: self.epoch,
                    peer_node_id: self.peer,
                    identity: TerminalIdentity::Certified,
                    expected_term_cap: *self.cap_token,
                    term_attached: false,
                };
                finish_export(
                    conn,
                    session,
                    self.profile.user,
                    self.checks,
                    os,
                    None,
                    self.profile.export_root.as_deref(),
                )
            }
            Service::Rexec => Err("rexec requires the byte-session handoff".into()),
        }
    }
}
