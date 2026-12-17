//! The login-session supervisor (LOGIN-MESH-DESIGN §9.3, login step 9).
//!
//! One per interactive login (fbcons's desktop session, `auth/login`'s
//! console session).  It re-reads the domain CRL whenever it changes,
//! under the one policy in `crypto::crl`, and re-checks the session user's
//! certificate at the epoch the CRL publishes.  When the certificate is
//! revoked or has expired it ends the session:
//!
//! 1. `delkey user=<name>` on the session's factotum, so no new mesh
//!    mount or dial can be made with the user's keys;
//! 2. `hangup` to `/proc/<pid>/notepg` (the session's note group);
//! 3. after a grace period, `kill` to the note group and to
//!    `/proc/<pid>/ctl`;
//! 4. a log line for each step.
//!
//! A stale CRL never ends a session (owner Q5): it is logged once.  The
//! session's mesh channels are not this supervisor's: a server hangs up a
//! revoked peer itself (meshsession's per-frame check and cpusrv's watch).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crypto::cert::{CertError, InlineAuthorityDir, MeshCert, RoaringCrl};
use crypto::crl::{CrlFloor, CrlStamp, Freshness, current_epoch, decode_crl, freshness, recheck};
use r9_cmdlib::quote;

use crate::attr::AttrList;
use crate::login::FactotumIo;
use crate::proto::noise_ik::unhex;

/// The session user, as the login's factotum holds it.
#[derive(Clone, Debug)]
pub struct Principal {
    /// The login name.
    pub user: String,
    /// The mesh domain.
    pub dom: String,
    /// The user certificate the login unlocked.
    pub cert: MeshCert,
    /// The delegated authorities above it (`subca=`), each re-checked too.
    pub issuers: Vec<MeshCert>,
}

/// What a supervisor needs from a factotum `ctl` listing.
#[derive(Clone, Debug)]
pub struct Watched {
    /// The session user.
    pub principal: Principal,
    /// The domain authority (`mesh_ca`).
    pub authority: InlineAuthorityDir,
    /// The `mesh_ca epoch=` floor.
    pub ca_epoch: u16,
    /// The signed CRL file (`mesh_crl path=`), if one is configured.
    pub crl_path: Option<String>,
    /// The `mesh_crl seq= epoch=` factotum has accepted.
    pub floor: CrlFloor,
}

fn keys(listing: &str) -> impl Iterator<Item = AttrList> + '_ {
    listing.lines().filter_map(|l| l.strip_prefix("key ")).map(AttrList::parse)
}

fn hex32(s: Option<&str>) -> Option<[u8; 32]> {
    unhex(s?)?.try_into().ok()
}

/// The `mesh_ca` key a `ctl` listing (or a `login.keys` file) pins for
/// `dom`, as the authority a CRL is verified against.
pub fn authority_from_ctl(listing: &str, dom: &str) -> Option<(InlineAuthorityDir, u16)> {
    keys(listing).find_map(|a| {
        if a.find_val("proto") != Some("mesh_ca") || a.find_val("dom") != Some(dom) {
            return None;
        }
        let kid = a.find_val("kid").and_then(|k| k.parse().ok()).unwrap_or(1);
        let epoch = a.find_val("epoch").and_then(|e| e.parse().ok()).unwrap_or(0);
        let root_ed25519_pub = hex32(a.find_val("pub"))?;
        Some((InlineAuthorityDir { root_kid: kid, root_ed25519_pub, delegated: None }, epoch))
    })
}

/// Read what to watch for `user` from a `ctl` listing: the `mesh_id` the
/// login tagged `user=<name>`, its domain's `mesh_ca` and `mesh_crl`.
pub fn watched_from_ctl(listing: &str, user: &str) -> Result<Watched, String> {
    let id = keys(listing)
        .find(|a| a.find_val("proto") == Some("mesh_id") && a.find_val("user") == Some(user))
        .ok_or_else(|| format!("no mesh_id for user {}", quote(user)))?;
    let dom = id.find_val("dom").ok_or("mesh_id without dom")?.to_string();
    let cert = id
        .find_val("cert")
        .and_then(unhex)
        .and_then(|b| MeshCert::from_bytes(&b).ok())
        .ok_or("mesh_id without a valid cert")?;
    let issuers = crate::proto::noise_ik::key_chain(&id)?.into_iter().map(|(c, _)| c).collect();
    let (authority, ca_epoch) = authority_from_ctl(listing, &dom)
        .ok_or_else(|| format!("no mesh_ca for dom {}", quote(&dom)))?;
    let crl = keys(listing)
        .find(|a| a.find_val("proto") == Some("mesh_crl") && a.find_val("dom") == Some(&dom));
    let num = |a: &AttrList, n: &str| a.find_val(n).and_then(|v| v.parse().ok()).unwrap_or(0);
    let (crl_path, floor) = match crl {
        Some(a) => (
            a.find_val("path").map(str::to_string),
            CrlFloor { seq: num(&a, "seq"), epoch: num(&a, "epoch") as u16 },
        ),
        None => (None, CrlFloor::default()),
    };
    Ok(Watched {
        principal: Principal { user: user.to_string(), dom, cert, issuers },
        authority,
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
    /// The CRL is stale or was refused; the session goes on (owner Q5).
    Stale(String),
    /// The user's certificate is revoked or expired: end the session.
    End(CertError),
}

/// The re-check state of one session.
#[derive(Debug)]
pub struct Supervisor {
    watched: Watched,
    crl: RoaringCrl,
    stamp: Option<CrlStamp>,
    last: Option<Vec<u8>>,
}

impl Supervisor {
    /// Watch `watched`'s principal.
    pub fn new(watched: Watched) -> Supervisor {
        Supervisor { watched, crl: RoaringCrl::default(), stamp: None, last: None }
    }

    /// The watched principal.
    pub fn principal(&self) -> &Principal {
        &self.watched.principal
    }

    /// The epoch the certificate is checked against.
    pub fn epoch(&self) -> u16 {
        current_epoch(self.watched.floor.epoch, self.watched.ca_epoch)
    }

    /// Look at the CRL file's bytes (`None`: unreadable) dated `mtime`.
    pub fn check(&mut self, raw: Option<&[u8]>, mtime: u64, now: u64) -> Verdict {
        let mut refused = None;
        match raw {
            None => refused = Some("CRL unreadable".to_string()),
            Some(raw) if self.last.as_deref() == Some(raw) => {
                if let Some(s) = self.stamp.as_mut() {
                    s.published_unix = s.published_unix.max(mtime);
                }
            }
            Some(raw) => {
                let w = &self.watched;
                match decode_crl(raw, &w.principal.dom, &w.authority, w.floor.epoch, w.floor.seq)
                    .map_err(|e| format!("CRL refused: {e:?}"))
                    .and_then(|(crl, h)| {
                        w.floor.admit(&h).map(|_| (crl, h)).map_err(|e| e.to_string())
                    }) {
                    Ok((crl, header)) => {
                        self.watched.floor.raise(&header);
                        self.crl = crl;
                        self.stamp = Some(CrlStamp::of(&header, mtime));
                        self.last = Some(raw.to_vec());
                    }
                    Err(e) => refused = Some(e),
                }
            }
        }
        let p = &self.watched.principal;
        for cert in core::iter::once(&p.cert).chain(&p.issuers) {
            if let Err(e) = recheck(cert, &self.crl, self.epoch()) {
                return Verdict::End(e);
            }
        }
        let fresh = freshness(self.stamp.as_ref(), self.watched.floor.epoch, now);
        match (refused, fresh) {
            (Some(e), f) if !f.is_fresh() => Verdict::Stale(format!("{f} ({e})")),
            (Some(e), _) => Verdict::Stale(e),
            (None, Freshness::Fresh) => Verdict::Ok,
            (None, f) => Verdict::Stale(f.to_string()),
        }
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
/// wait up to `grace` for the leader to go, then `kill`.  Returns the log.
pub fn end_session(
    io: &mut impl FactotumIo,
    procs: &mut impl Procs,
    principal: &Principal,
    pid: u32,
    why: &CertError,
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
/// looks (the caller sets it when the session's leader is reaped).  Every
/// log line goes to `log`.  Returns whether the session was ended.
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
    let path = watched.crl_path.clone().unwrap_or_default();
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
