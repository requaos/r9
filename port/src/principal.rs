//! principal — the per-process mesh principal (K-L2).
//!
//! Each login binds a fresh session ID to a verified certificate tuple.
//! Display ownership can change without changing process membership.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use alloc::sync::Arc;
pub use crypto::identity::login::{Login as Principal, ParsedLogin, SessionId};
use crypto::identity::{CertificateRef, Domain, Uid};
use ds::idset64::IdSet64;
use ds::roaring::RoaringBitmap;
use ds::slab::chunked::ChunkedSlab;

use crate::Result;
mod resume;
mod view;
pub(crate) use view::{read_view, write_view};
#[cfg(test)]
pub(crate) use view::write_for;
pub use resume::{ChecksumResume, checksum_resume, take_resume};
pub(crate) use resume::posted;
use crate::mcslock::{Lock, LockNode};

pub const EALREADY: &str = "devcap: principal already set";
pub const EREVOKED: &str = "principal: revoked";
pub const EFORKREVOKED: &str = "rfork: principal revoked";
pub const EPID: &str = "principal: pid out of range";
pub const EBADTEXT: &str = "principal: malformed principal";
pub const EBADSEL: &str = "devcap: revoke needs domain and uid or serial";
pub const EDUPSESSION: &str = "principal: session already exists";
pub const ENOSESSION: &str = "principal: no active session";
pub const EATTACHED: &str = "principal: session already attached";
pub const ESTALE: &str = "principal: stale attachment";

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub(crate) enum Selector {
    Logout(Principal),
    User(Domain, Uid),
    Certificate(CertificateRef),
}

impl Selector {
    pub fn parse(text: &[u8]) -> Result<Self> {
        let text =
            core::str::from_utf8(text.strip_suffix(b"\n").unwrap_or(text)).map_err(|_| EBADSEL)?;
        let mut domain = None;
        let mut uid = None;
        let mut issuer = None;
        let mut serial = None;
        for word in text.split(' ') {
            let (name, value) = word.split_once('=').ok_or(EBADSEL)?;
            match name {
                "dom" if domain.is_none() => {
                    domain = Some(value.parse::<Domain>().map_err(|_| EBADSEL)?)
                }
                "uid" if uid.is_none() => uid = Some(value.parse().map_err(|_| EBADSEL)?),
                "issuer" if issuer.is_none() => issuer = Some(value.parse().map_err(|_| EBADSEL)?),
                "serial" if serial.is_none() => serial = Some(value.parse().map_err(|_| EBADSEL)?),
                _ => return Err(EBADSEL),
            }
        }
        let domain = domain.filter(|d| d.0 != [0; 16]).ok_or(EBADSEL)?;
        match (uid, issuer, serial) {
            (Some(user), None, None) => Ok(Self::User(domain, user)),
            (None, Some(issuer_id), Some(serial)) => {
                Ok(Self::Certificate(CertificateRef { domain, issuer_id, serial }))
            }
            _ => Err(EBADSEL),
        }
    }

    pub fn matches(&self, p: &Principal) -> bool {
        match *self {
            Self::Logout(login) => login == *p,
            Self::User(domain, uid) => domain == p.leaf.domain && p.uid == uid,
            Self::Certificate(cert) => p.leaf == cert || p.parent == Some(cert),
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DisplayMode {
    Fullscreen,
    Window,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SessionInfo {
    pub sid: SessionId,
    pub display: Option<DisplayMode>,
    pub generation: u64,
}

struct Instance {
    view: view::Port,
    resume: Option<ChecksumResume>,
    principal: Principal,
    block: Arc<[u8]>,
    effective: IdSet64,
    pids: RoaringBitmap,
    revoked: bool,
    display: Option<DisplayMode>,
    viewer: Option<SessionId>,
    generation: u64,
}

impl Instance {
    fn info(&self) -> SessionInfo {
        SessionInfo { sid: self.principal.sid, display: self.display, generation: self.generation }
    }

    fn visible_to(&self, p: Principal) -> bool {
        !self.revoked && self.principal.leaf.domain == p.leaf.domain && self.principal.uid == p.uid
    }

    fn allows(&self, capability: &str) -> bool {
        capability_gid(capability).is_some_and(|gid| self.effective.contains(gid))
    }
}

fn capability_gid(capability: &str) -> Option<u64> {
    // Nix mesh.authority.groups bit positions, plus the opt-in net caps.
    match capability {
        "wheel" => Some(0),
        "compute" => Some(1),
        "storage" => Some(2),
        "gpu" => Some(3),
        "members" => Some(4),
        "net_admin" => Some(5),
        "net" => Some(6),
        _ => None,
    }
}

struct Table {
    instances: ChunkedSlab<Instance, 8>,
    members: RoaringBitmap,
    closed_sids: BTreeSet<[u8; 16]>,
}

impl Table {
    const fn new() -> Self {
        Self {
            instances: ChunkedSlab::new(),
            members: RoaringBitmap::new(),
            closed_sids: BTreeSet::new(),
        }
    }

    fn find(&self, pid: u32) -> Option<usize> {
        if !self.members.contains(pid) {
            return None;
        }
        self.instances.iter().find(|(_, inst)| inst.pids.contains(pid)).map(|(i, _)| i)
    }

    fn active(&self, pid: u32) -> Result<Principal> {
        let inst = self.find(pid).and_then(|i| self.instances.get(i)).ok_or(ENOSESSION)?;
        if inst.revoked {
            return Err(EREVOKED);
        }
        Ok(inst.principal)
    }

    fn login(
        &mut self,
        pid: u32,
        p: Principal,
        block: Arc<[u8]>,
        effective: IdSet64,
        resume: Option<ChecksumResume>,
        display: Option<DisplayMode>,
    ) -> Result<()> {
        if self.closed_sids.contains(&p.sid.0) {
            return Err(EREVOKED);
        }
        if self.instances.iter().any(|(_, inst)| inst.principal.sid == p.sid) {
            return Err(EDUPSESSION);
        }
        let i = self.instances.lowest_free();
        self.instances.grow_to_cover(i);
        let mut pids = RoaringBitmap::new();
        pids.insert(pid);
        let instance = Instance {
            view: view::Port::default(),
            principal: p,
            block,
            effective,
            pids,
            revoked: false,
            display,
            resume,
            viewer: None,
            generation: 1,
        };
        assert!(matches!(self.instances.replace(i, instance), Ok(None)));
        self.members.insert(pid);
        Ok(())
    }

    /// Losing a display closes its nested views, not their jobs.
    fn detach_tree(&mut self, sid: SessionId) {
        let mut pending = alloc::vec![sid];
        while let Some(parent) = pending.pop() {
            for (_, inst) in self.instances.iter_mut() {
                if inst.viewer == Some(parent) {
                    inst.view.clear();
                    pending.push(inst.principal.sid);
                    inst.viewer = None;
                    inst.display = None;
                    inst.generation = inst.generation.saturating_add(1);
                }
            }
        }
    }

    fn leave(&mut self, pid: u32) {
        let Some(i) = self.find(pid) else { return };
        self.members.remove(pid);
        let mut lost=None;
        let empty = self.instances.get_mut(i).is_some_and(|inst| {
            if inst.view.owner == Some(pid) {
                inst.view = view::Port::default();
                inst.viewer = None;
                inst.display = None;
                inst.generation = inst.generation.saturating_add(1);
                lost=Some(inst.principal.sid);
            }
            inst.pids.remove(pid);
            inst.pids.is_empty()
        });
        if let Some(sid)=lost {self.detach_tree(sid);}
        if empty {
            let inst = self.instances.take(i).expect("last session member");
            self.closed_sids.insert(inst.principal.sid.0);
            self.detach_tree(inst.principal.sid);
        }
    }
}

static TABLE: Lock<Table> = Lock::new("principal", Table::new());

fn key(pid: u64) -> Result<u32> {
    if pid == 0 {
        return Err(EPID);
    }
    u32::try_from(pid).map_err(|_| EPID)
}

/// The principal of `pid`, revoked or not (a dying process stays accountable).
pub fn of(pid: u64) -> Option<Principal> {
    let pid = u32::try_from(pid).ok()?;
    let node = LockNode::new();
    let t = TABLE.lock(&node);
    t.find(pid).and_then(|i| t.instances.get(i)).map(|inst| inst.principal)
}

/// Whether a bound, verified principal session for `pid` carries `capability`.
/// `None` means no principal session is bound (single-user / unbound hostowner).
pub(crate) fn current_allows(pid: u64, capability: &str) -> Option<bool> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(allowed) = test_support::lookup(pid, capability) {
        return Some(allowed);
    }
    let pid = u32::try_from(pid).ok()?;
    let node = LockNode::new();
    let t = TABLE.lock(&node);
    let inst = t.find(pid).and_then(|i| t.instances.get(i))?;
    if inst.revoked {
        return Some(false);
    }
    Some(inst.allows(capability))
}

/// Give `pid` its principal; refused if it already has one.
pub(crate) fn grant(pid: u64, block: Arc<[u8]>, text: &[u8]) -> Result<()> {
    let (p, resume) = posted(&block)?;
    let block = if resume.is_some() {
        Arc::from(crate::proc_mig::snapshot_login(&block)?)
    } else { block };
    let effective = ParsedLogin::decode(&block).map_err(|_| EBADTEXT)?.effective;
    if p.to_text() != text {
        return Err(EBADTEXT);
    }
    let pid = key(pid)?;
    let node = LockNode::new();
    let mut t = TABLE.lock(&node);
    if t.members.contains(pid) {
        return Err(EALREADY);
    }
    let display = resume.is_none().then_some(DisplayMode::Fullscreen);
    t.login(pid, p, block, effective, resume, display)
}

/// The SID must be open and any active target session with it must carry the
/// exact authenticated login tuple.
pub(crate) fn ensure_sid_usable(login: &Principal) -> Result<()> {
    let node = LockNode::new();
    let t = TABLE.lock(&node);
    ensure_sid_open_locked(&t, login.sid)?;
    if let Some((_, inst)) = t.instances.iter().find(|(_, inst)| inst.principal.sid == login.sid)
        && inst.principal != *login
    {
        return Err(EUNVERIFIED);
    }
    Ok(())
}

fn ensure_sid_open_locked(t: &Table, sid: SessionId) -> Result<()> {
    if t.closed_sids.contains(&sid.0)
        || t.instances.iter().any(|(_, inst)| inst.principal.sid == sid && inst.revoked)
    {
        return Err(EREVOKED);
    }
    Ok(())
}

fn caller() -> Result<u32> {
    if crate::devcons::current_user()? == b"none" {
        return Err(ENOSESSION);
    }
    key(crate::devcons::current_pid()?)
}

pub fn sessions() -> Result<Vec<SessionInfo>> {
    let pid = caller()?;
    let node = LockNode::new();
    let t = TABLE.lock(&node);
    let owner = t.active(pid)?;
    Ok(t.instances.iter().filter(|(_, s)| s.visible_to(owner)).map(|(_, s)| s.info()).collect())
}

pub(crate) fn listing() -> Result<Vec<u8>> {
    let mut text = alloc::string::String::new();
    use core::fmt::Write;
    for s in sessions()? {
        let mode = match s.display {
            None => "detached",
            Some(DisplayMode::Window) => "window",
            Some(DisplayMode::Fullscreen) => "fullscreen",
        };
        for b in s.sid.0 {
            write!(text, "{b:02x}").unwrap();
        }
        writeln!(text, " {} {mode}", s.generation).unwrap();
    }
    Ok(text.into_bytes())
}

pub(crate) fn presentation(line: &[u8]) -> Result<()> {
    let mut args = core::str::from_utf8(line).map_err(|_| EBADTEXT)?.split_ascii_whitespace();
    let mode = match args.next() {
        Some("detach") => None,
        Some("window") => Some(DisplayMode::Window),
        Some("fullscreen") => Some(DisplayMode::Fullscreen),
        _ => return Err(EBADTEXT),
    };
    let sid = args.next().ok_or(EBADTEXT)?.parse::<SessionId>().map_err(|_| EBADTEXT)?;
    let generation = args.next().ok_or(EBADTEXT)?.parse::<u64>().map_err(|_| EBADTEXT)?;
    if args.next().is_some() {
        return Err(EBADTEXT);
    }
    let view = sessions()?.into_iter().find(|s| s.sid == sid).ok_or(ENOSESSION)?;
    if view.generation != generation {
        return Err(ESTALE);
    }
    set_display(view, mode).map(|_| ())
}

/// Compare-and-swap the presentation only. A late disconnect cannot close a newer view.
pub fn set_display(expected: SessionInfo, display: Option<DisplayMode>) -> Result<SessionInfo> {
    let pid = caller()?;
    let node = LockNode::new();
    let mut t = TABLE.lock(&node);
    let owner = t.active(pid)?;
    let viewer = t.instances.get(t.find(pid).ok_or(ENOSESSION)?).ok_or(ENOSESSION)?;
    if viewer.display.is_none() {
        return Err(ENOSESSION);
    }
    if display == Some(DisplayMode::Fullscreen)
        && t.instances
            .iter()
            .any(|(_, s)| s.viewer == Some(owner.sid) && s.display == Some(DisplayMode::Fullscreen))
    {
        return Err(EATTACHED);
    }
    let i = t
        .instances
        .iter()
        .find(|(_, s)| s.principal.sid == expected.sid && s.visible_to(owner))
        .map(|(i, _)| i)
        .ok_or(ENOSESSION)?;
    let target = t.instances.get_mut(i).expect("visible session");
    if target.info() != expected {
        return Err(ESTALE);
    }
    match (target.display, display) {
        (Some(_), Some(_)) => return Err(EATTACHED),
        (None, None) => return Err(ESTALE),
        (Some(_), None) if owner.sid != expected.sid && target.viewer != Some(owner.sid) => {
            return Err(ENOSESSION);
        }
        _ => (),
    }
    target.generation = target.generation.checked_add(1).ok_or(ESTALE)?;
    target.view.clear();
    target.display = display;
    target.viewer = display.map(|_| owner.sid);
    let next = target.info();
    if display.is_none() {
        t.detach_tree(expected.sid);
    }
    Ok(next)
}

pub(crate) fn self_logout() -> Result<Selector> {
    let pid = caller()?;
    let node = LockNode::new();
    TABLE.lock(&node).active(pid).map(Selector::Logout)
}

/// The rfork child joins its parent's instance; refused from a revoked one.
pub fn fork(parent: u64, child: u64) -> Result<()> {
    let Ok(parent) = u32::try_from(parent) else { return Ok(()) };
    let node = LockNode::new();
    let mut t = TABLE.lock(&node);
    let Some(i) = t.find(parent) else { return Ok(()) };
    let child = key(child)?;
    if t.members.contains(child) {
        return Err(EALREADY);
    }
    let inst = t.instances.get_mut(i).expect("parent instance");
    if inst.revoked || inst.resume.is_some() {
        return Err(EFORKREVOKED);
    }
    inst.pids.insert(child);
    t.members.insert(child);
    Ok(())
}

pub fn exit(pid: u64) {
    let Ok(pid) = u32::try_from(pid) else { return };
    let node = LockNode::new();
    TABLE.lock(&node).leave(pid);
}

/// The principal a `/proc/<pid>/snap` carries; a revoked one refuses.
pub fn for_snapshot(pid: u64) -> Result<Option<Principal>> {
    let pid = key(pid)?;
    let node = LockNode::new();
    let t = TABLE.lock(&node);
    match t.find(pid).and_then(|i| t.instances.get(i)) {
        Some(inst) if inst.revoked => Err(EREVOKED),
        Some(inst) => Ok(Some(inst.principal)),
        None => Ok(None),
    }
}

/// Decode a canonical `R9LOGIN\0` block and bind `pid` to its principal on
/// restore. Rejoins an existing active session for that login, refuses a
/// closed/revoked or mismatched one, never transfers a display reservation,
/// and `principal::exit(pid)` removes the restored member.
pub fn bind_migrated(pid: u64, login_block: &[u8]) -> Result<Principal> {
    let decoded = ParsedLogin::decode(login_block).map_err(|_| EBADTEXT)?;
    let p = decoded.login;
    p.validate().map_err(|_| EBADTEXT)?;
    let effective = decoded.effective;
    let pid = key(pid)?;
    let node = LockNode::new();
    let mut t = TABLE.lock(&node);
    if t.members.contains(pid) {
        return Err(EALREADY);
    }
    ensure_sid_open_locked(&t, p.sid)?;
    let existing = t.instances.iter().find(|(_, inst)| inst.principal.sid == p.sid).map(|(i, _)| i);
    if let Some(i) = existing {
        let inst = t.instances.get_mut(i).ok_or(ENOSESSION)?;
        if inst.revoked {
            return Err(EREVOKED);
        }
        if inst.principal != p {
            return Err(EUNVERIFIED);
        }
        inst.pids.insert(pid);
        t.members.insert(pid);
        return Ok(p);
    }
    t.login(pid, p, Arc::from(login_block), effective, None, None)?;
    Ok(p)
}

/// A single trailer cannot describe a mixed family, an anonymous capture, or
/// a drop to `none`.
pub fn check_member(identity: Option<Principal>, pid: u64, user: &[u8]) -> Result<()> {
    let Some(identity) = identity else { return Err(EANONYMOUS) };
    if user.is_empty()
        || user == b"none"
        || for_snapshot(pid)? != Some(identity)
    {
        return Err("principal: unrepresentable snapshot identity");
    }
    Ok(())
}

/// Fork and revoke serialize on TABLE. Never sweep a subsequent login into this batch.
pub(crate) fn revoke(sel: &Selector, mut kill: impl FnMut(u64) -> Result<()>) -> Result<()> {
    let mut batch = Vec::new();
    {
        let node = LockNode::new();
        let mut t = TABLE.lock(&node);
        let mut closed = Vec::new();
        for (_, inst) in t.instances.iter_mut() {
            if !inst.revoked && sel.matches(&inst.principal) {
                inst.revoked = true;
                inst.view.clear();
                inst.display = None;
                inst.viewer = None;
                closed.push(inst.principal.sid);
                batch.extend(inst.pids.iter());
            }
        }
        for sid in closed {
            t.closed_sids.insert(sid.0);
            t.detach_tree(sid);
        }
    }
    let mut result = Ok(());
    for pid in batch {
        match kill(u64::from(pid)) {
            Ok(()) | Err("devproc: no such process") => (),
            Err(e) => result = Err(e),
        }
    }
    result
}

// ---------------------------------------------------------------------------
// The migration target's check
// ---------------------------------------------------------------------------

pub const EANONYMOUS: &str = "principal: snapshot carries no principal";
pub const EUNVERIFIED: &str = "principal: missing or mismatched verified login";

/// Preflight is not an installation permit. The destination agent must authorize the commit.
pub fn check_target(
    stream: &[u8],
    current: &r9_identity_store::Current<'_>,
    live: Option<Principal>,
    peer: &[u8; 32],
    floor: u16,
) -> Result<Vec<u8>> {
    let block = crate::proc_mig::snapshot_login(stream)?;
    let live = live.ok_or(ENOSESSION)?;
    live.validate().map_err(|_| EUNVERIFIED)?;
    ensure_sid_usable(&live)?;
    let groups = current.verify_login(block, &live, peer, floor).map_err(|_| EUNVERIFIED)?;
    if matches!(groups.user_name(), "" | "none" | "root")
        || !groups.allows_named(live.policy_domain, "cpu_access")
    {
        return Err(EUNVERIFIED);
    }
    Ok(groups.user_name().as_bytes().to_vec())
}

pub(crate) fn snapshot_block(p: Principal) -> Result<Arc<[u8]>> {
    let node = LockNode::new();
    let t = TABLE.lock(&node);
    t.instances
        .iter()
        .find(|(_, s)| !s.revoked && s.principal == p)
        .map(|(_, s)| s.block.clone())
        .ok_or(EREVOKED)
}

#[cfg(test)]
pub(crate) fn reset() {
    let node = LockNode::new();
    let mut t = TABLE.lock(&node);
    t.instances.take_all();
    t.members = RoaringBitmap::new();
    t.closed_sids.clear();
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use alloc::vec::Vec;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    thread_local! {
        static BOUND: RefCell<BTreeMap<u64, Vec<Vec<u8>>>> =
            const { RefCell::new(BTreeMap::new()) };
    }

    pub(crate) struct CapabilityGuard {
        pid: u64,
        prev: Option<Vec<Vec<u8>>>,
    }

    impl Drop for CapabilityGuard {
        fn drop(&mut self) {
            BOUND.with(|bound| {
                let mut bound = bound.borrow_mut();
                match self.prev.take() {
                    Some(prev) => {
                        bound.insert(self.pid, prev);
                    }
                    None => {
                        bound.remove(&self.pid);
                    }
                }
            });
        }
    }

    pub(crate) fn bind(pid: u64, allowed: &[&str]) -> CapabilityGuard {
        let caps = allowed.iter().map(|cap| cap.as_bytes().to_vec()).collect();
        let prev = BOUND.with(|bound| bound.borrow_mut().insert(pid, caps));
        CapabilityGuard { pid, prev }
    }

    pub fn with<R>(pid: u64, allowed: &[&str], f: impl FnOnce() -> R) -> R {
        let _guard = bind(pid, allowed);
        f()
    }

    pub(crate) fn lookup(pid: u64, capability: &str) -> Option<bool> {
        BOUND.with(|bound| {
            bound.borrow().get(&pid).map(|caps| {
                caps.iter().any(|cap| cap.as_slice() == capability.as_bytes())
            })
        })
    }
}
