//! Certified service owner. The independent watch is consulted before every effect.

use super::{
    Accepted, Identity, Login, Registry, Request, Service, View, noise,
    validate_session_material,
};
use crate::pump::Hangup;
use crypto::identity::{ParsedCredential, RootPin};
use r9_identity_store::{
    Authorized, Checkpoint, Pair, PolicyLimits, Publication, RECEIPT_LEN, verify_receipt,
};
use std::io::Read;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Supply a live, independently acquired receipt and trusted Unix time, never peer inputs.
pub trait Watch {
    fn read(&mut self) -> Result<([u8; RECEIPT_LEN], u64), String>;
}

/// Reopen a trusted authority endpoint on every decision, including after restart.
pub struct FileWatch(pub PathBuf);

impl Watch for FileWatch {
    fn read(&mut self) -> Result<([u8; RECEIPT_LEN], u64), String> {
        let mut file = std::fs::File::open(&self.0).map_err(|_| "witness unavailable")?;
        let mut receipt = [0; RECEIPT_LEN];
        file.read_exact(&mut receipt).map_err(|_| "incomplete witness")?;
        if file.read(&mut [0]).map_err(|_| "witness read failed")? != 0 {
            return Err("surplus witness bytes".into());
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| "clock unavailable")?;
        Ok((receipt, now.as_secs()))
    }
}

pub struct Live<'a, W> {
    watch: W,
    key: [u8; 32],
    current: Checkpoint,
    observed: Checkpoint,
    cache: Authorized<'a>,
    registry: Registry,
    local: Option<ParsedCredential>,
}

impl<'a, W: Watch> Live<'a, W> {
    pub fn start(
        mut watch: W,
        key: [u8; 32],
        pins: &'a [RootPin],
        limits: PolicyLimits,
        pair: Pair<'a>,
        crl: &[u8],
        capacity: usize,
    ) -> Result<Self, String> {
        let (receipt, now) = watch.read()?;
        let current = verify_receipt(&receipt, &key).map_err(|_| "invalid publication witness")?;
        let list = Publication { crl, published_unix: current.crl.published_unix };
        let cache = Authorized::verify(pins, limits, current, pair, list, now)
            .map_err(|_| "unwitnessed startup publication")?;
        let mut registry = Registry::new(capacity);
        registry.recheck(Ok(View { source: &cache, witnessed: current, now_unix: now }))?;
        Ok(Self { watch, key, current, observed: current, cache, registry, local: None })
    }

    fn observe(&mut self, crl: Option<&[u8]>) -> Result<(u64, usize), String> {
        let checked = self.watch.read().and_then(|(receipt, now)| {
            let next =
                verify_receipt(&receipt, &self.key).map_err(|_| "invalid publication witness")?;
            next.check_successor(self.observed).map_err(|_| "witness rollback")?;
            self.observed = next;
            if let Some(crl) = crl {
                let list = Publication { crl, published_unix: next.crl.published_unix };
                self.cache
                    .refresh_crl(next, list, now)
                    .map_err(|_| "invalid publication update")?;
                self.current = next;
            }
            if next != self.current {
                return Err("publication update required".into());
            }
            let view = View { source: &self.cache, witnessed: next, now_unix: now };
            if let Some(local) = &self.local {
                check_local(&view, local)?;
            }
            Ok(view)
        });
        let now = checked.as_ref().map(|v| v.now_unix).unwrap_or_default();
        self.registry.recheck(checked).map(|removed| (now, removed))
    }

    /// Run even with no active I/O. A missing update drains the old sessions.
    pub fn tick(&mut self, crl: Option<&[u8]>) -> Result<usize, String> {
        self.observe(crl).map(|(_, removed)| removed)
    }

    /// In-process Noise responder. Supply fresh ephemeral and token keys from the protected owner.
    pub fn respond(
        &mut self,
        server: &noise::Server<'_>,
        request: &Request<'_>,
        ephemeral: noise::Secret,
        token_key: noise::Secret,
        msg1: &[u8],
    ) -> Result<(Vec<u8>, Accepted), String> {
        let (now, _) = self.observe(None)?;
        let view = View { source: &self.cache, witnessed: self.current, now_unix: now };
        let own = ParsedCredential::from_bytes(server.local.credential)
            .map_err(|_| "invalid local credential")?;
        if let Some(local) = &self.local {
            if own.leaf() != local.leaf() || own.authority() != local.authority() {
                return Err("service profile changed; restart required".into());
            }
        } else {
            check_local(&view, &own)?;
        }
        let (reply, done) = server
            .respond(now, ephemeral, token_key, msg1, |proof| view.authorize_noise(request, proof))
            .map_err(|_| "Noise admission refused")?;
        validate_session_material(
            &done.outcome.session_secret,
            done.outcome.token(),
            &done.outcome.peer_static_pub,
            &done.outcome.peer_node_id(),
        )?;
        let (now, _) = self.observe(None)?;
        self.local.get_or_insert(own);
        let credential = ParsedCredential::from_bytes(done.peer_credential())
            .map_err(|_| "invalid peer credential")?;
        let session = View { source: &self.cache, witnessed: self.current, now_unix: now }.admit(
            request,
            credential,
            done.outcome.peer_static_pub,
        )?;
        if done.outcome.grant().get(144..) != Some(session.identity().effective_frame.as_slice()) {
            return Err("grant changed during admission".into());
        }
        let cap_token = noise::Secret::new(*done.outcome.token());
        Ok((reply, Accepted { session, cap_token, session_secret: done.outcome.session_secret }))
    }

    pub fn register(&mut self, session: super::Session, hangup: Hangup) -> Result<Login, String> {
        if self.local.is_none() {
            hangup();
            return Err("no authenticated service profile".into());
        }
        let view = self.observe(None).map(|(now, _)| View {
            source: &self.cache,
            witnessed: self.current,
            now_unix: now,
        });
        self.registry.register(session, hangup, view)
    }

    pub fn detach(&mut self, login: Login) -> Result<(), String> {
        self.registry.detach(login)
    }

    pub fn close(&mut self, login: Login) -> bool {
        self.registry.close(login)
    }

    pub fn dispatch<T>(
        &mut self,
        login: Login,
        service: Service,
        user: &str,
        effect: impl FnOnce(&Identity) -> Result<T, String>,
    ) -> Result<T, String> {
        let (now, _) = self.observe(None)?;
        self.registry.dispatch(
            login,
            service,
            user,
            Ok(View { source: &self.cache, witnessed: self.current, now_unix: now }),
            effect,
        )
    }
}

pub(super) fn check_local(
    view: &View<'_, Authorized<'_>>,
    own: &ParsedCredential,
) -> Result<(), String> {
    view.decide(|current| {
        own.verify(
            current.credential_root(),
            &own.leaf().fields.static_x25519_pub,
            current.checkpoint().crl.fields.current_epoch,
            current.crl(),
        )
        .map_err(|_| "local service credential refused")?;
        Ok(())
    })
}
