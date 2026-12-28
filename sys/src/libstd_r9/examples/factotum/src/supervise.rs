//! The login-session supervisor. It re-verifies the domain's canonical
//! `R9CRL\0\0\0` under the independently pinned `mesh_ca` root and re-checks
//! the session user's full-width certificate references and UID. Missing,
//! stale, rolled-back or wrongly signed lists never verify as fresh.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crypto::crl::{CrlStamp, current_epoch, freshness};
use crypto::identity::{
    CertificateRef, CrlFields, CrlState, CredentialError, Domain, IssuerId, Revocations, Serial,
    Uid, VerifiedCrl,
};
use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::login::FactotumIo;

/// The session user, as the login's factotum holds it.
#[derive(Clone, Debug)]
pub struct Principal {
    /// The login name.
    pub user: String,
    /// The mesh domain.
    pub dom: String,
    /// Full-width leaf certificate reference.
    pub leaf: CertificateRef,
    /// Full-width delegated parent reference, when present.
    pub parent: Option<CertificateRef>,
    /// Full-width user UID for a user certificate.
    pub uid: Option<Uid>,
    /// Leaf validity range.
    pub valid_from: u16,
    pub expires: u16,
}

/// The highest CRL fields accepted by factotum's `mesh_crl` key.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Floor {
    pub seq: u64,
    pub epoch: u16,
}

/// What a supervisor needs from a factotum `ctl` listing.
#[derive(Clone, Debug)]
pub struct Watched {
    /// The session user.
    pub principal: Principal,
    /// The independently pinned domain root.
    pub pin: crypto::identity::RootPin,
    /// The `mesh_ca epoch=` floor.
    pub ca_epoch: u16,
    /// The signed CRL file (`mesh_crl path=`), if one is configured.
    pub crl_path: Option<String>,
    /// The `mesh_crl seq= epoch=` factotum has accepted.
    pub floor: Floor,
}

fn keys(listing: &str) -> impl Iterator<Item = AttrList> + '_ {
    listing.lines().filter_map(|l| l.strip_prefix("key ")).map(AttrList::parse)
}

fn parse_u16(a: &AttrList, n: &str) -> Option<u16> {
    a.find_val(n)?.parse().ok()
}

fn parse_u64(a: &AttrList, n: &str) -> Option<u64> {
    a.find_val(n)?.parse().ok()
}

/// The canonical `mesh_ca` key a `ctl` listing (or `login.keys` file) pins
/// for `dom`, with its configured epoch floor.
pub fn authority_from_ctl(listing: &str, dom: &str) -> Option<(crypto::identity::RootPin, u16)> {
    keys(listing).find_map(|a| {
        if a.find_val("proto") != Some("mesh_ca") || a.find_val("dom") != Some(dom) {
            return None;
        }
        crate::meshkey::root_pin_from_attrs(&a, dom).ok()
    })
}

/// Read what to watch for `user` from a canonical `ctl` listing.
pub fn watched_from_ctl(listing: &str, user: &str) -> Result<Watched, String> {
    let id = keys(listing)
        .find(|a| a.find_val("proto") == Some("mesh_id") && a.find_val("user") == Some(user))
        .ok_or_else(|| format!("no mesh_id for user {}", quote(user)))?;
    let dom = id.find_val("dom").ok_or("mesh_id without dom")?.to_string();
    let domain = Domain::from_name(&dom);
    let uid = id
        .find_val("uid")
        .ok_or("mesh_id without uid")?
        .parse::<Uid>()
        .map_err(|_| "mesh_id uid is not canonical".to_string())?;
    let issuer = id
        .find_val("issuer")
        .ok_or("mesh_id without issuer")?
        .parse::<IssuerId>()
        .map_err(|_| "mesh_id issuer is not canonical".to_string())?;
    let serial = id
        .find_val("serial")
        .ok_or("mesh_id without serial")?
        .parse::<Serial>()
        .map_err(|_| "mesh_id serial is not canonical".to_string())?;
    let valid_from = parse_u16(&id, "valid_from").ok_or("mesh_id without valid_from")?;
    let expires = parse_u16(&id, "expires").ok_or("mesh_id without expires")?;
    let leaf = CertificateRef { domain, issuer_id: issuer, serial };
    let parent = match (id.find_val("parent_issuer"), id.find_val("parent_serial")) {
        (None, None) => None,
        (Some(pi), Some(ps)) => {
            let issuer_id: IssuerId =
                pi.parse().map_err(|_| "mesh_id parent_issuer is not canonical".to_string())?;
            let serial: Serial =
                ps.parse().map_err(|_| "mesh_id parent_serial is not canonical".to_string())?;
            Some(CertificateRef { domain, issuer_id, serial })
        }
        _ => return Err("mesh_id parent fields go together".into()),
    };
    let (pin, ca_epoch) = authority_from_ctl(listing, &dom)
        .ok_or_else(|| format!("no mesh_ca for dom {}", quote(&dom)))?;
    let crl = keys(listing)
        .find(|a| a.find_val("proto") == Some("mesh_crl") && a.find_val("dom") == Some(&dom));
    let (crl_path, floor) = match crl {
        Some(a) => (
            a.find_val("path").map(str::to_string),
            Floor {
                seq: parse_u64(&a, "seq").unwrap_or(0),
                epoch: parse_u16(&a, "epoch").unwrap_or(0),
            },
        ),
        None => (None, Floor::default()),
    };
    Ok(Watched {
        principal: Principal {
            user: user.to_string(),
            dom,
            leaf,
            parent,
            uid: Some(uid),
            valid_from,
            expires,
        },
        pin,
        ca_epoch,
        crl_path,
        floor,
    })
}

/// One look at the CRL.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// The session may go on.
    Ok,
    /// The CRL is missing, stale, rolled back or refused; fail closed.
    Stale(String),
    /// The user's certificate is revoked or expired: end the session.
    End(CredentialError),
}

/// The re-check state of one session.
pub struct Supervisor {
    watched: Watched,
    state: CrlState,
    last_fields: Option<CrlFields>,
    last_error: Option<String>,
}

impl Supervisor {
    /// Watch `watched`'s principal.
    pub fn new(watched: Watched) -> Supervisor {
        Supervisor { watched, state: CrlState::default(), last_fields: None, last_error: None }
    }

    /// The watched principal.
    pub fn principal(&self) -> &Principal {
        &self.watched.principal
    }

    /// The epoch the certificate is checked against.
    pub fn epoch(&self) -> u16 {
        let published = self.last_fields.map_or(self.watched.floor.epoch, |f| f.current_epoch);
        current_epoch(published, self.watched.ca_epoch)
    }

    fn check_principal(&self, fresh: &crypto::identity::FreshCrl<'_>, epoch: u16) -> Option<CredentialError> {
        let p = &self.watched.principal;
        if fresh.is_certificate_revoked(p.leaf) {
            return Some(CredentialError::RevokedCertificate(p.leaf));
        }
        if let Some(parent) = p.parent
            && fresh.is_certificate_revoked(parent)
        {
            return Some(CredentialError::RevokedCertificate(parent));
        }
        if let Some(uid) = p.uid
            && fresh.is_user_revoked(p.leaf.domain, uid)
        {
            return Some(CredentialError::RevokedUser(p.leaf.domain, uid));
        }
        if p.valid_from < fresh.min_valid_epoch() {
            return Some(CredentialError::BelowEpochFloor);
        }
        if !(p.valid_from..=p.expires).contains(&epoch) {
            return Some(CredentialError::OutsideValidity);
        }
        None
    }

    /// Look at the canonical CRL file's bytes (`None`: unreadable) dated `mtime`.
    pub fn check(&mut self, raw: Option<&[u8]>, mtime: u64, now: u64) -> Verdict {
        let mut refused = None;
        match raw {
            None => refused = Some("CRL unreadable".to_string()),
            Some(raw) => {
                let mut state = std::mem::take(&mut self.state);
                let result = (|| -> Result<(CrlFields, crypto::crl::Freshness), String> {
                    let verified = VerifiedCrl::verify(raw, &self.watched.pin, mtime)
                        .map_err(|e| format!("CRL refused: {e:?}"))?;
                    let fields = verified.fields();
                    if fields.seq < self.watched.floor.seq
                        || fields.current_epoch < self.watched.floor.epoch
                    {
                        return Err(format!(
                            "CRL rollback refused: seq {} epoch {} below accepted {} {}",
                            fields.seq,
                            fields.current_epoch,
                            self.watched.floor.seq,
                            self.watched.floor.epoch
                        ));
                    }
                    state.publish(verified, now).map_err(|e| match e {
                        crypto::identity::CrlError::Freshness(f) => f.to_string(),
                        other => format!("CRL refused: {other:?}"),
                    })?;
                    let fresh = state.fresh(now).map_err(|e| match e {
                        crypto::identity::CrlError::Freshness(f) => f.to_string(),
                        other => format!("CRL refused: {other:?}"),
                    })?;
                    let fields = fresh.fields();
                    let stamp = CrlStamp {
                        seq: fields.seq,
                        epoch: fields.current_epoch,
                        published_unix: mtime,
                    };
                    let verdict = freshness(
                        Some(&stamp),
                        self.watched.floor.epoch.max(fields.current_epoch),
                        now,
                    );
                    Ok((fields, verdict))
                })();
                match result {
                    Ok((fields, verdict)) => {
                        self.state = state;
                        self.last_fields = Some(fields);
                        self.last_error = None;
                        if !verdict.is_fresh() {
                            refused = Some(verdict.to_string());
                        }
                    }
                    Err(e) => {
                        self.state = state;
                        self.last_error = Some(e.clone());
                        refused = Some(e);
                    }
                }
            }
        }
        let fresh = self.state.fresh(now);
        if let Ok(fresh) = fresh {
            let epoch = current_epoch(fresh.fields().current_epoch, self.watched.ca_epoch);
            if let Some(err) = self.check_principal(&fresh, epoch) {
                return Verdict::End(err);
            }
            if refused.is_none() {
                return Verdict::Ok;
            }
        }
        let why = refused
            .or_else(|| self.state.fresh(now).err().map(|e| format!("CRL refused: {e:?}")))
            .or_else(|| self.last_error.clone())
            .unwrap_or_else(|| "CRL stale".to_string());
        Verdict::Stale(why)
    }
}

/// The session's processes: `/proc/<pid>/{notepg,ctl}` (H27, H20.5).
pub trait Procs {
    /// Post `note` to `pid`'s note group.
    fn post_group(&mut self, pid: u32, note: &str) -> Result<(), String>;
    /// Write `msg` to `pid`'s ctl.
    fn ctl(&mut self, pid: u32, msg: &str) -> Result<(), String>;
    /// Whether `pid` still exists.
    fn alive(&mut self, pid: u32) -> bool;
}

/// [`Procs`] over a `/proc` tree (a directory in tests).
pub struct ProcFs(pub PathBuf);

impl ProcFs {
    fn write(&self, pid: u32, file: &str, msg: &str) -> Result<(), String> {
        use std::io::Write;
        let path = self.0.join(pid.to_string()).join(file);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|mut f| f.write_all(msg.as_bytes()))
            .map_err(|e| format!("{}: {e}", path.display()))
    }
}

impl Procs for ProcFs {
    fn post_group(&mut self, pid: u32, note: &str) -> Result<(), String> {
        self.write(pid, "notepg", note)
    }
    fn ctl(&mut self, pid: u32, msg: &str) -> Result<(), String> {
        self.write(pid, "ctl", msg)
    }
    fn alive(&mut self, pid: u32) -> bool {
        self.0.join(pid.to_string()).join("status").exists()
    }
}

/// End `pid`'s session for `why`: drop the user's keys, post `hangup`,
/// wait up to `grace` for the leader to go, then `kill`. Returns the log.
pub fn end_session(
    io: &mut impl FactotumIo,
    procs: &mut impl Procs,
    principal: &Principal,
    pid: u32,
    why: &CredentialError,
    grace: Duration,
) -> Vec<String> {
    let user = &principal.user;
    let mut log = vec![format!("{user}: certificate {why:?}; ending session {pid}")];
    let step = |log: &mut Vec<String>, what: String, r: Result<(), String>| match r {
        Ok(()) => log.push(what),
        Err(e) => log.push(format!("{what}: {e}")),
    };
    step(
        &mut log,
        format!("delkey user={user}"),
        io.ctl_write(&format!("delkey user={}", quote(user))),
    );
    step(&mut log, format!("hangup note group {pid}"), procs.post_group(pid, "hangup"));
    let tick = Duration::from_millis(50).min(grace);
    let mut waited = Duration::ZERO;
    while waited < grace && procs.alive(pid) {
        std::thread::sleep(tick);
        waited += tick.max(Duration::from_millis(1));
    }
    if procs.alive(pid) {
        step(&mut log, format!("kill note group {pid}"), procs.post_group(pid, "kill"));
        step(&mut log, format!("kill {pid}"), procs.ctl(pid, "kill"));
    }
    log
}

/// A CRL file as the supervisor reads it.
pub trait CrlFile {
    /// The bytes (`None`: unreadable) and mtime.
    fn read(&mut self) -> (Option<Vec<u8>>, u64);
}

/// [`CrlFile`] over a path.
pub struct PathCrl(pub PathBuf);

impl CrlFile for PathCrl {
    fn read(&mut self) -> (Option<Vec<u8>>, u64) {
        let mtime = std::fs::metadata(&self.0)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        (std::fs::read(&self.0).ok(), mtime)
    }
}

/// Seconds since 1970.
pub fn wall_clock() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// How often a supervisor looks at the CRL.
pub const POLL: Duration = Duration::from_secs(30);
/// How long a session has between `hangup` and `kill`.
pub const GRACE: Duration = Duration::from_secs(5);

/// Supervise `pid` until it exits or is ended: `stop` is polled between
/// looks (the caller sets it when the session's leader is reaped). Every
/// log line goes to `log`. Returns whether the session was ended.
#[allow(clippy::too_many_arguments)]
pub fn supervise(
    mut sup: Supervisor,
    crl: &mut impl CrlFile,
    io: &mut impl FactotumIo,
    procs: &mut impl Procs,
    pid: u32,
    every: Duration,
    grace: Duration,
    clock: impl Fn() -> u64,
    stop: impl Fn() -> bool,
    mut log: impl FnMut(&str),
) -> bool {
    let mut said: Option<String> = None;
    loop {
        if stop() || !procs.alive(pid) {
            return false;
        }
        let (raw, mtime) = crl.read();
        match sup.check(raw.as_deref(), mtime, clock()) {
            Verdict::End(why) => {
                for line in end_session(io, procs, sup.principal(), pid, &why, grace) {
                    log(&line);
                }
                return true;
            }
            Verdict::Stale(why) if said.as_deref() != Some(&why) => {
                log(&format!(
                    "{}: {why}; the session goes on, mesh dials refused",
                    sup.principal().user
                ));
                said = Some(why);
            }
            Verdict::Ok if said.is_some() => {
                log(&format!("{}: CRL fresh again", sup.principal().user));
                said = None;
            }
            _ => {}
        }
        let mut slept = Duration::ZERO;
        while slept < every {
            if stop() {
                return false;
            }
            let step = (every - slept).min(Duration::from_millis(20));
            std::thread::sleep(step);
            slept += step;
        }
    }
}

/// [`supervise`] a login on the real system: the CRL `watched` names (or
/// nothing to re-read), `/proc`, the wall clock and stderr.
pub fn supervise_login(
    io: &mut impl FactotumIo,
    user: &str,
    pid: u32,
    stop: impl Fn() -> bool,
    tag: &str,
) -> Result<bool, String> {
    let listing = io.ctl_read()?;
    let watched = watched_from_ctl(&listing, user)?;
    let path = watched.crl_path.clone().ok_or("no signed mesh_crl path for supervision")?;
    let mut crl = PathCrl(Path::new(&path).to_path_buf());
    Ok(supervise(
        Supervisor::new(watched),
        &mut crl,
        io,
        &mut ProcFs(PathBuf::from("/proc")),
        pid,
        POLL,
        GRACE,
        wall_clock,
        stop,
        |line| eprintln!("{tag}: {line}"),
    ))
}
