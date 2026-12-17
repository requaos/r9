//! Certified CPU/import listener. One isolated service account per profile.

use super::{Accepted, FileWatch, Request, Service, Session, View, Watch, respond};
use crate::pump::Admit;
use crate::sealed_session::CloneState;
use crate::session::{Checks, Duplex, Running, SessionOs, export_tree, finish_cpu, finish_export};
use crypto::crl::{CrlStamp, freshness};
use crypto::identity::{
    Domain, GROUP_LIMITS, MAX_CREDENTIAL_LEN, MAX_CRL_LEN, ParsedCredential, Principal, Subject,
    Uid, directory,
};
use crypto::lane::Direction;
use crypto::noise_ik::node_id_from_pubkey;
use meshsession::segmented::{Exchange, Rpc, terminal};
use r9_identity_store::{Authorized, Checkpoint, Pair, PolicyLimits, Publication, verify_receipt};
use r9term_proto::handshake::{ReverseTermSession, TerminalIdentity};
use r9term_proto::mux::SealedAeadMux;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

    pub fn preflight(&self, local_user: &str) -> Result<(), String> {
        terminal::profile(&self.name)?;
        if self.user != local_user
            || matches!(local_user, "" | "none" | "root")
            || self.epoch_floor == 0
            || self.user.chars().any(|c| c.is_control() || c.is_whitespace() || c == '/')
        {
            return Err("a dedicated mapped service account is required".into());
        }
        match (&self.service, &self.export_root) {
            (Service::Cpu, None) => (),
            (Service::Import, Some(path))
                if path.starts_with('/')
                    && path != "/"
                    && !path.contains('\0')
                    && export_tree(&format!("/mnt/export{path}"))? == *path => {}
            _ => return Err("invalid service/export root".into()),
        }
        let (ack, now) = self.current()?;
        self.with_view(ack, now, |_| Ok(()))
    }

    pub fn accept(
        &self,
        stream: &mut (impl Read + std::io::Write),
        rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    ) -> Result<Connection, String> {
        let cancel = AtomicBool::new(false);
        let exchange = Exchange::new(stream, Instant::now() + Duration::from_secs(60), &cancel);
        let params = terminal::profile(&self.name)?;
        let ((accepted, ack, now), transcript) = exchange.raw_server(|service, user, msg1| {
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
        let Accepted { session, session_secret, cap_token } = accepted;
        let peer = node_id_from_pubkey(&session.peer);
        let checks = checks(self.clone(), session, ack, now);
        if !(checks.admit)() {
            return Err("revoked before attach".into());
        }
        Ok(Connection {
            profile: self.clone(),
            checks,
            peer,
            transcript,
            session_secret,
            cap_token,
            epoch: ack.crl.fields.current_epoch,
            now,
        })
    }
}

fn checks(profile: Profile, session: Session, ack: Checkpoint, now: u64) -> Checks {
    let state = Mutex::new(Some((session, ack, now)));
    let admit: Admit = Arc::new(move || {
        let Ok(mut slot) = state.lock() else { return false };
        let Some((mut session, old, last)) = slot.take() else { return false };
        let Ok((next, now)) = profile.current() else { return false };
        if now < last {
            return false;
        }
        if old == next {
            let fields = next.crl.fields;
            let stamp = CrlStamp {
                seq: fields.seq,
                epoch: fields.current_epoch,
                published_unix: next.crl.published_unix,
            };
            if freshness(Some(&stamp), fields.current_epoch, now).into_result().is_err() {
                return false;
            }
        } else if profile.with_view(next, now, |view| session.recheck(view)).is_err() {
            return false;
        }
        *slot = Some((session, next, now));
        true
    });
    let tick = admit.clone();
    Checks {
        admit,
        certified: true,
        watch: Box::new(move |close| {
            meshsession::crl::watch_check(Duration::from_secs(1), move || tick(), move || close())
        }),
    }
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
                    .map_err(|e| format!("v2 clone: {e:?}"))?;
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
        }
    }
}
