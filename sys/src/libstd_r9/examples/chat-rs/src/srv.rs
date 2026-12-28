#![forbid(unsafe_code)]

//! The 9P2000 chat tree and its `r9-rbac` room policy.
//!
//! `/mnt/chat/ctl` creates rooms; each room exposes `ctl`, `log`, `post`
//! and `members`.  Every walk and open resolves the caller through a
//! compiled canonical `R9RBAC\0\0` policy, so an unauthorized peer or the
//! anonymous Tier-0 principal sees no room metadata and no transcript bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use r9_9p::{
    DMDIR, Fid, Handler, OREAD, Qid, Result as P9Result, STREAM_OPEN_READ, Stat, VolatilityClass,
};
use crypto::identity::{Domain, Uid};
use ds::idset64::IdSet64;
use r9_rbac::{
    DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PolicyScopeIndex,
    PrincipalRecord, ProviderRecord, QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
};

pub use crate::model::{MemberPerms, Message, Principal, RoomInfo, RoomMode};

/// The mount point the tree is exported under.
pub const CHAT_ROOT: &str = "/mnt/chat";

const SCOPE_ROOT: u16 = 1;
const SCOPE_MNT: u16 = 2;
const SCOPE_CHAT: u16 = 3;
const FIRST_ROOM_SCOPE: u16 = 16;
const ROLE_BASE: u16 = 1;
const ROLE_PUBLIC: u16 = 2;
const FIRST_ROOM_ROLE: u16 = 0x0100;
const STREAM_CREDIT_WINDOW: u32 = 64 * 1024;

/// A verified canonical RBAC policy. The evaluator only needs the folded tables.
pub type CompiledPolicy = DecodedPolicy;

/// One room and its in-memory transcript.
#[derive(Clone, Debug)]
struct Room {
    info: RoomInfo,
    members: BTreeMap<Uid, MemberPerms>,
    messages: Vec<Message>,
}

/// The state shared by every 9P conversation on a chat server.
pub struct ChatState {
    rooms: BTreeMap<String, Room>,
    users: BTreeSet<Uid>,
    acl: Acl,
    acl_seq: u64,
    next_message: u64,
    clock: u64,
    changed: Arc<Condvar>,
}

impl ChatState {
    fn empty() -> Self {
        let rooms = BTreeMap::new();
        let users = BTreeSet::new();
        let acl = Acl::compile(&rooms, &users, 1);
        Self {
            rooms,
            users,
            acl,
            acl_seq: 1,
            next_message: 1,
            clock: 1,
            changed: Arc::new(Condvar::new()),
        }
    }

    fn rebuild(&mut self) {
        self.acl_seq = self.acl_seq.saturating_add(1);
        self.acl = Acl::compile(&self.rooms, &self.users, self.acl_seq);
        self.changed.notify_all();
    }

    fn ensure_user(&mut self, uid: Uid) -> bool {
        if self.users.insert(uid) {
            self.rebuild();
            true
        } else {
            false
        }
    }

    fn create_room(&mut self, owner: Uid, name: &str, mode: RoomMode) -> Result<RoomInfo, String> {
        self.users.insert(owner);
        if !crate::model::valid_room_name(name) {
            return Err(String::from("bad room name"));
        }
        if self.rooms.contains_key(name) {
            return Err(format!("room {name} already exists"));
        }
        let mut members = BTreeMap::new();
        members.insert(owner, MemberPerms::BOTH);
        let info = RoomInfo {
            name: name.to_owned(),
            mode,
            owner,
            members: members.keys().copied().collect::<BTreeSet<_>>(),
            messages: 0,
        };
        self.rooms
            .insert(name.to_owned(), Room { info: info.clone(), members, messages: Vec::new() });
        self.rebuild();
        Ok(info)
    }

    fn add_member(&mut self, room: &str, uid: Uid, perms: MemberPerms) -> Result<(), String> {
        self.users.insert(uid);
        let Some(room_state) = self.rooms.get_mut(room) else {
            return Err(format!("room {room} does not exist"));
        };
        room_state.members.insert(uid, perms);
        room_state.info.members = room_state.members.keys().copied().collect();
        self.rebuild();
        Ok(())
    }

    fn remove_member(&mut self, room: &str, uid: Uid) -> Result<(), String> {
        let Some(room_state) = self.rooms.get_mut(room) else {
            return Err(format!("room {room} does not exist"));
        };
        room_state.members.remove(&uid);
        room_state.info.members = room_state.members.keys().copied().collect();
        self.rebuild();
        Ok(())
    }

    fn set_mode(&mut self, room: &str, mode: RoomMode) -> Result<(), String> {
        let Some(room_state) = self.rooms.get_mut(room) else {
            return Err(format!("room {room} does not exist"));
        };
        room_state.info.mode = mode;
        self.rebuild();
        Ok(())
    }

    fn append(&mut self, principal: Principal, room: &str, body: &str) -> Result<Message, String> {
        let body = body.trim_end_matches(['\n', '\r']);
        if body.is_empty() {
            return Err(String::from("empty message"));
        }
        let uid = principal.uid().ok_or_else(|| String::from("permission denied"))?;
        if !self.acl.permit(principal, Some(room), PermMask::WRITE | PermMask::APPEND) {
            return Err(String::from("permission denied"));
        }
        let timestamp = self.clock;
        self.clock = self.clock.saturating_add(1);
        let id = self.next_message;
        self.next_message = self.next_message.saturating_add(1);
        let some_room =
            self.rooms.get_mut(room).ok_or_else(|| format!("room {room} does not exist"))?;
        let message = Message {
            id,
            room: room.to_owned(),
            uid,
            sender: crate::model::name_for_uid(uid),
            timestamp,
            body: body.to_owned(),
        };
        some_room.messages.push(message.clone());
        some_room.info.messages = some_room.messages.len();
        self.changed.notify_all();
        Ok(message)
    }

    fn transcript(&self, principal: Principal, room: &str) -> Result<Vec<Message>, String> {
        if !self.acl.permit(principal, Some(room), PermMask::READ) {
            return Err(String::from("permission denied"));
        }
        self.rooms
            .get(room)
            .map(|room_state| room_state.messages.clone())
            .ok_or_else(|| format!("room {room} does not exist"))
    }

    fn summaries(&self, principal: Principal) -> Vec<RoomInfo> {
        self.rooms
            .values()
            .filter(|room| self.acl.permit(principal, Some(&room.info.name), PermMask::READ))
            .map(|room| RoomInfo {
                messages: room.messages.len(),
                members: room.members.keys().copied().collect(),
                ..room.info.clone()
            })
            .collect()
    }

    fn info(&self, principal: Principal, room: &str) -> Option<RoomInfo> {
        self.rooms.get(room).and_then(|room_state| {
            self.acl.permit(principal, Some(room), PermMask::READ).then(|| RoomInfo {
                messages: room_state.messages.len(),
                members: room_state.members.keys().copied().collect(),
                ..room_state.info.clone()
            })
        })
    }

    fn room_exists(&self, room: &str) -> bool {
        self.rooms.contains_key(room)
    }

    fn room_owner(&self, room: &str) -> Option<Uid> {
        self.rooms.get(room).map(|room_state| room_state.info.owner)
    }

    fn room_readable(&self, principal: Principal, room: &str) -> bool {
        self.acl.permit(principal, Some(room), PermMask::READ)
    }

    fn room_walkable(&self, principal: Principal, room: &str) -> bool {
        self.acl.permit(principal, Some(room), PermMask::WALK)
    }

    fn room_postable(&self, principal: Principal, room: &str) -> bool {
        self.acl.permit(principal, Some(room), PermMask::WRITE | PermMask::APPEND)
    }
}

/// The compiled room policy.
struct Acl {
    policy: CompiledPolicy,
    room_scopes: BTreeMap<String, u16>,
}

impl Acl {
    fn compile(rooms: &BTreeMap<String, Room>, users: &BTreeSet<Uid>, policy_seq: u64) -> Self {
        let mut scopes = vec![
            scope_record(SCOPE_ROOT, 0, "/"),
            scope_record(SCOPE_MNT, SCOPE_ROOT, "/mnt"),
            scope_record(SCOPE_CHAT, SCOPE_MNT, CHAT_ROOT),
        ];
        let mut rules = vec![
            rule(SCOPE_ROOT, ROLE_BASE, PermMask::WALK),
            rule(SCOPE_MNT, ROLE_BASE, PermMask::WALK),
            rule(SCOPE_CHAT, ROLE_BASE, PermMask::WALK | PermMask::READ),
        ];
        let mut room_scopes = BTreeMap::new();

        for (index, (name, room)) in rooms.iter().enumerate() {
            let scope_id = FIRST_ROOM_SCOPE.saturating_add(index as u16);
            let read_role = FIRST_ROOM_ROLE.saturating_add((index as u16) * 2);
            let post_role = read_role.saturating_add(1);
            room_scopes.insert(name.clone(), scope_id);
            scopes.push(scope_record(scope_id, SCOPE_CHAT, &format!("{CHAT_ROOT}/{name}")));
            rules.push(rule(scope_id, read_role, PermMask::WALK | PermMask::READ | PermMask::STAT));
            rules.push(rule(
                scope_id,
                post_role,
                PermMask::WALK | PermMask::WRITE | PermMask::APPEND,
            ));
            if room.info.mode == RoomMode::Public {
                rules.push(rule(
                    scope_id,
                    ROLE_PUBLIC,
                    PermMask::WALK
                        | PermMask::READ
                        | PermMask::WRITE
                        | PermMask::APPEND
                        | PermMask::STAT,
                ));
            }
        }

        rules.sort_by_key(|rule| (rule.scope_id, rule.role_id));

        let roles = member_roles(rooms);
        let mut all_users: BTreeSet<Uid> = users.clone();
        all_users.extend(roles.keys().copied());
        let mut principals = Vec::new();
        for uid in all_users {
            let active_roles = roles.get(&uid).cloned().unwrap_or_default();
            let flags = if active_roles.is_empty() {
                0
            } else {
                r9_rbac::PRIN_FLAG_HAS_EXPLICIT_ROLES
            };
            principals.push(PrincipalRecord {
                provider_slot: 0,
                flags,
                uid,
                mapped_uid: uid,
                projected_groups: IdSet64::new(),
                active_roles,
                overrides: Vec::new(),
            });
        }
        principals.sort_by_key(|principal| (principal.provider_slot, principal.uid.get()));
        let user_labels = principals
            .iter()
            .map(|principal| crate::model::name_for_uid(principal.mapped_uid))
            .collect::<Vec<_>>();
        let domain_hash = Domain::from_name("chat-rs.local").0;
        scopes = scopes
            .into_iter()
            .map(|mut scope| {
                scope.path_hash64 = r9_rbac::wire::scope_path_hash64(&domain_hash, &scope.canon_path);
                scope
            })
            .collect();
        let header = DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq,
            issued_epoch: 1,
            min_valid_epoch: 1,
            anon_perm_ceiling: PermMask::EMPTY,
            anon_flags: 0,
            anon_role_id: None,
            domain_hash,
            provider_count: 1,
            claim_count: 0,
            scope_count: scopes.len() as u32,
            rule_count: rules.len() as u32,
            principal_count: principals.len() as u32,
            projection_count: 0,
            quota_profile_count: 2,
            quota_binding_count: 0,
            arena_byte_len: 0,
            issuer_id: crypto::identity::IssuerId::new([0x11; 16]).expect("nonzero issuer"),
            body_blake3: [0u8; 32],
            ed25519_sig: [0u8; 64],
        };
        Self {
            policy: DecodedPolicy {
                header,
                providers: vec![ProviderRecord {
                    provider_slot: 0,
                    enabled: true,
                    crl_fail_closed: true,
                    provider_domain_hash: domain_hash,
                    group_ceiling: IdSet64::new(),
                    allowed_perm_ceiling: PermMask::ALL_V1,
                    default_roles: vec![ROLE_BASE, ROLE_PUBLIC],
                    max_crl_staleness_sec: 3600,
                }],
                claims: Vec::new(),
                scopes,
                scope_role_rules: rules,
                principals,
                projections: Vec::new(),
                quota: QuotaPolicy::default(),
                directory: DirectoryLabels {
                    sequence: 1,
                    digest: [0u8; 32],
                    user_labels,
                    group_labels: Vec::new(),
                    block_len: 0,
                },
            },
            room_scopes,
        }
    }

    fn permit(&self, principal: Principal, room: Option<&str>, need: PermMask) -> bool {
        let Some(uid) = principal.uid() else {
            return false;
        };
        let Some(ctx) = self.policy.resolve_principal(0, uid, &IdSet64::new()) else {
            return false;
        };
        let index = PolicyScopeIndex::new(&self.policy);
        for scope in [SCOPE_ROOT, SCOPE_MNT, SCOPE_CHAT] {
            if !ctx.evaluate_scope(&index, scope).contains(PermMask::WALK) {
                return false;
            }
        }
        let Some(room) = room else {
            return true;
        };
        let Some(scope_id) = self.room_scopes.get(room) else {
            return false;
        };
        ctx.evaluate_scope(&index, *scope_id).contains(need)
    }
}

fn scope_record(id: u16, parent: u16, path: &str) -> ScopeRecord {
    ScopeRecord {
        scope_id: id,
        parent_scope_id: parent,
        canon_path: path.to_owned(),
        path_hash64: 0,
        scope_mode: ScopeMode::ExplicitAcl,
        stateless_epoch: 1,
        flags: 0,
    }
}

fn rule(scope_id: u16, role_id: u16, allow: PermMask) -> ScopeRuleEntry {
    ScopeRuleEntry { scope_id, role_id, allow, guard_deny: PermMask::EMPTY }
}

fn member_roles(rooms: &BTreeMap<String, Room>) -> BTreeMap<Uid, Vec<u16>> {
    let mut out: BTreeMap<Uid, Vec<u16>> = BTreeMap::new();
    for (index, room) in rooms.values().enumerate() {
        let read_role = FIRST_ROOM_ROLE.saturating_add((index as u16) * 2);
        let post_role = read_role.saturating_add(1);
        for (&uid, perms) in &room.members {
            let roles = out.entry(uid).or_default();
            if perms.read {
                roles.push(read_role);
            }
            if perms.post {
                roles.push(post_role);
            }
        }
    }
    out
}

/// A 9P chat server.  Clones share rooms and the compiled policy.
#[derive(Clone)]
pub struct ChatServer {
    inner: Arc<Mutex<ChatState>>,
}

impl Default for ChatServer {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatServer {
    /// An empty server.
    pub fn new() -> Self {
        Self { inner: Arc::new(Mutex::new(ChatState::empty())) }
    }

    /// The public `lobby` and the private `pair_ab` from Suite 5.1.
    pub fn seeded() -> Self {
        let server = Self::new();
        {
            let mut state = server.state();
            let larry = Uid::new(1001).unwrap();
            let curly = Uid::new(1002).unwrap();
            let _ = state.create_room(larry, "lobby", RoomMode::Public);
            let _ = state.create_room(larry, "pair_ab", RoomMode::Private);
            let _ = state.add_member("pair_ab", curly, MemberPerms::BOTH);
        }
        server
    }

    fn state(&self) -> MutexGuard<'_, ChatState> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Create a room; the owner becomes a full member.
    pub fn create_room(&self, owner: Uid, name: &str, mode: RoomMode) -> Result<RoomInfo, String> {
        self.state().create_room(owner, name, mode)
    }

    /// Add or update a room member.
    pub fn add_member(&self, room: &str, uid: Uid, perms: MemberPerms) -> Result<(), String> {
        self.state().add_member(room, uid, perms)
    }

    /// Remove a room member.
    pub fn remove_member(&self, room: &str, uid: Uid) -> Result<(), String> {
        self.state().remove_member(room, uid)
    }

    /// Change a room's visibility policy.
    pub fn set_mode(&self, room: &str, mode: RoomMode) -> Result<(), String> {
        self.state().set_mode(room, mode)
    }

    /// Append a message as `principal`.
    pub fn append(&self, principal: Principal, room: &str, body: &str) -> Result<Message, String> {
        let mut state = self.state();
        if let Some(uid) = principal.uid() {
            state.ensure_user(uid);
        }
        state.append(principal, room, body)
    }

    /// Read a transcript, enforcing the room's read ACL.
    pub fn transcript(&self, principal: Principal, room: &str) -> Result<Vec<Message>, String> {
        let mut state = self.state();
        if let Some(uid) = principal.uid() {
            state.ensure_user(uid);
        }
        state.transcript(principal, room)
    }

    /// The rooms visible to `principal`, with message counts.
    pub fn summaries(&self, principal: Principal) -> Vec<RoomInfo> {
        let mut state = self.state();
        if let Some(uid) = principal.uid() {
            state.ensure_user(uid);
        }
        state.summaries(principal)
    }

    /// One visible room's metadata.
    pub fn room_info(&self, principal: Principal, room: &str) -> Option<RoomInfo> {
        let mut state = self.state();
        if let Some(uid) = principal.uid() {
            state.ensure_user(uid);
        }
        state.info(principal, room)
    }

    /// The global control text for `principal`.
    pub fn ctl_text(&self, principal: Principal) -> Result<String, String> {
        let mut state = self.state();
        if let Some(uid) = principal.uid() {
            state.ensure_user(uid);
        }
        ctl_text_with(&state, principal)
    }
}

fn ctl_text_with(state: &ChatState, principal: Principal) -> Result<String, String> {
    if principal.is_anonymous() {
        return Err(String::from("permission denied"));
    }
    let mut out = String::from("# /mnt/chat: room <name> <mode> <owner> <members> <messages>\n");
    for room in state.summaries(principal) {
        out.push_str(&format!(
            "room {} {} {} {} {}\n",
            room.name,
            room.mode.as_str(),
            room.owner,
            room.members.len(),
            room.messages
        ));
    }
    Ok(out)
}

/// The node a chat fid points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatNode {
    /// The tree root.
    Root,
    /// The global control file.
    Ctl,
    /// A room directory.
    RoomDir(String),
    /// A room's metadata file.
    RoomCtl(String),
    /// The read-only transcript.
    RoomLog(String),
    /// The append-only post file.
    RoomPost(String),
    /// The membership file.
    RoomMembers(String),
}

impl ChatNode {
    fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::RoomDir(_))
    }

    fn room(&self) -> Option<&str> {
        match self {
            Self::RoomDir(room)
            | Self::RoomCtl(room)
            | Self::RoomLog(room)
            | Self::RoomPost(room)
            | Self::RoomMembers(room) => Some(room),
            _ => None,
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::Ctl => String::from("ctl"),
            Self::RoomDir(room) => room.clone(),
            Self::RoomCtl(_) => String::from("ctl"),
            Self::RoomLog(_) => String::from("log"),
            Self::RoomPost(_) => String::from("post"),
            Self::RoomMembers(_) => String::from("members"),
        }
    }
}

/// The handler's per-fid state.
#[derive(Clone, Debug, Default)]
pub struct ChatAux {
    /// Where the fid points.
    pub node: Option<ChatNode>,
    /// The identity resolved at attach.
    pub principal: Principal,
    /// Whether `Topen` succeeded.
    pub opened: bool,
}

impl Handler for ChatServer {
    type Aux = ChatAux;

    fn name(&self) -> &str {
        "chat-rs"
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> P9Result<Qid> {
        let principal = Principal::from_uname(uname);
        if let Some(uid) = principal.uid() {
            self.state().ensure_user(uid);
        }
        let aname = String::from_utf8_lossy(aname);
        let aname = aname.trim();
        let node = if aname.is_empty() || aname == "/" {
            ChatNode::Root
        } else if let Some(room) = aname.strip_prefix("room/") {
            if !self.state().room_exists(room) {
                return Err(format!("room {room} does not exist"));
            }
            ChatNode::RoomDir(room.to_owned())
        } else {
            return Err(format!("no such attach point: {aname}"));
        };
        fid.aux = Some(ChatAux { node: Some(node.clone()), principal, opened: false });
        Ok(self.qid(&node, principal))
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> P9Result<()> {
        if let Some(aux) = &from.aux {
            to.aux =
                Some(ChatAux { node: aux.node.clone(), principal: aux.principal, opened: false });
        }
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> P9Result<Qid> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let current = aux.node.clone().ok_or_else(|| String::from("unknown fid"))?;
        let principal = aux.principal;
        let name = String::from_utf8_lossy(name);
        let name = name.as_ref();
        if name == "." {
            return Ok(self.qid(&current, principal));
        }
        if name == ".." {
            let parent = match &current {
                ChatNode::Root | ChatNode::Ctl => ChatNode::Root,
                ChatNode::RoomDir(_) => ChatNode::Root,
                ChatNode::RoomCtl(_)
                | ChatNode::RoomLog(_)
                | ChatNode::RoomPost(_)
                | ChatNode::RoomMembers(_) => {
                    ChatNode::RoomDir(current.room().unwrap_or_default().to_owned())
                }
            };
            set_node(fid, parent.clone());
            return Ok(self.qid(&parent, principal));
        }
        let state = self.state();
        let next = match &current {
            ChatNode::Root => match name {
                "ctl" => ChatNode::Ctl,
                room => {
                    if !state.room_exists(room) {
                        return Err(format!("file does not exist: {room}"));
                    }
                    if !state.room_walkable(principal, room) {
                        return Err(String::from("permission denied"));
                    }
                    ChatNode::RoomDir(room.to_owned())
                }
            },
            ChatNode::RoomDir(room) => {
                if !state.room_exists(room) {
                    return Err(String::from("window closed"));
                }
                match name {
                    "ctl" => ChatNode::RoomCtl(room.clone()),
                    "log" => {
                        if !state.room_readable(principal, room) {
                            return Err(String::from("permission denied"));
                        }
                        ChatNode::RoomLog(room.clone())
                    }
                    "post" => {
                        if !state.room_postable(principal, room) {
                            return Err(String::from("permission denied"));
                        }
                        ChatNode::RoomPost(room.clone())
                    }
                    "members" => {
                        if !state.room_readable(principal, room) {
                            return Err(String::from("permission denied"));
                        }
                        ChatNode::RoomMembers(room.clone())
                    }
                    _ => return Err(format!("file does not exist: {name}")),
                }
            }
            _ => return Err(String::from("not a directory")),
        };
        let qid = self.qid_with(&state, &next);
        set_node(fid, next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> P9Result<(Qid, u32)> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let node = aux.node.clone().ok_or_else(|| String::from("unknown fid"))?;
        let principal = aux.principal;
        let state = self.state();
        let writing = mode & 3 != OREAD;
        if principal.is_anonymous() {
            return Err(String::from("permission denied"));
        }
        match &node {
            ChatNode::Root | ChatNode::RoomDir(_) => {
                if writing {
                    return Err(String::from("permission denied"));
                }
                if let ChatNode::RoomDir(room) = &node
                    && !state.room_readable(principal, room)
                {
                    return Err(String::from("permission denied"));
                }
            }
            ChatNode::Ctl => {}
            ChatNode::RoomCtl(room) => {
                if writing {
                    if state.room_owner(room) != principal.uid() {
                        return Err(String::from("permission denied"));
                    }
                } else if !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
            }
            ChatNode::RoomLog(room) => {
                if writing || !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
            }
            ChatNode::RoomPost(room) => {
                if !writing || !state.room_postable(principal, room) {
                    return Err(String::from("permission denied"));
                }
            }
            ChatNode::RoomMembers(room) => {
                if writing {
                    if state.room_owner(room) != principal.uid() {
                        return Err(String::from("permission denied"));
                    }
                } else if !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
            }
        }
        let qid = self.qid_with(&state, &node);
        if let Some(aux) = &mut fid.aux {
            aux.opened = true;
        }
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let node = aux.node.clone().ok_or_else(|| String::from("unknown fid"))?;
        let principal = aux.principal;
        if principal.is_anonymous() {
            return Err(String::from("permission denied"));
        }
        let state = self.state();
        let data = match &node {
            ChatNode::Root => {
                let mut all = Vec::new();
                for child in std::iter::once(ChatNode::Ctl).chain(
                    state.summaries(principal).into_iter().map(|room| ChatNode::RoomDir(room.name)),
                ) {
                    if let Some(record) = self.stat_record(&state, &child, principal).to_vec() {
                        all.extend_from_slice(&record);
                    }
                }
                all
            }
            ChatNode::RoomDir(room) => {
                if !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
                let mut all = Vec::new();
                for child in [
                    ChatNode::RoomCtl(room.clone()),
                    ChatNode::RoomLog(room.clone()),
                    ChatNode::RoomPost(room.clone()),
                    ChatNode::RoomMembers(room.clone()),
                ] {
                    if let Some(record) = self.stat_record(&state, &child, principal).to_vec() {
                        all.extend_from_slice(&record);
                    }
                }
                all
            }
            ChatNode::Ctl => ctl_text_with(&state, principal)
                .map_err(|_| String::from("permission denied"))?
                .into_bytes(),
            ChatNode::RoomCtl(room) => {
                if !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
                room_ctl_text(&state, principal, room).into_bytes()
            }
            ChatNode::RoomLog(room) => {
                if !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
                room_log_bytes(&state, principal, room)
                    .map_err(|_| String::from("permission denied"))?
            }
            ChatNode::RoomPost(_) => return Err(String::from("write only")),
            ChatNode::RoomMembers(room) => {
                if !state.room_readable(principal, room) {
                    return Err(String::from("permission denied"));
                }
                members_text(&state, room).into_bytes()
            }
        };
        let data = slice_at(&data, offset, buf.len());
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, data: &[u8]) -> P9Result<u32> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let node = aux.node.clone().ok_or_else(|| String::from("unknown fid"))?;
        let principal = aux.principal;
        if principal.is_anonymous() {
            return Err(String::from("permission denied"));
        }
        let text = String::from_utf8_lossy(data);
        let mut state = self.state();
        match &node {
            ChatNode::Ctl => {
                for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    let mut words = line.split_whitespace();
                    match words.next().unwrap_or("") {
                        "new" | "room" => {
                            let name = words.next().ok_or("new requires a room name")?;
                            let mode = words
                                .next()
                                .and_then(RoomMode::parse)
                                .ok_or("new requires public|private")?;
                            let uid = principal
                                .uid()
                                .ok_or_else(|| String::from("permission denied"))?;
                            state.create_room(uid, name, mode)?;
                        }
                        "noop" => {}
                        other => return Err(format!("unknown ctl verb: {other}")),
                    }
                }
            }
            ChatNode::RoomCtl(room) | ChatNode::RoomMembers(room) => {
                if state.room_owner(room) != principal.uid() {
                    return Err(String::from("permission denied"));
                }
                for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    let mut words = line.split_whitespace();
                    match words.next().unwrap_or("") {
                        "add" => {
                            let uid = words
                                .next()
                                .ok_or("add requires a uid")?
                                .parse::<Uid>()
                                .map_err(|_| String::from("invalid uid"))?;
                            let perms = match words.next() {
                                Some(value) => MemberPerms::parse(value).ok_or_else(|| {
                                    String::from("permissions must be read|post|both")
                                })?,
                                None => MemberPerms::BOTH,
                            };
                            state.add_member(room, uid, perms)?;
                        }
                        "remove" | "del" => {
                            let uid = words
                                .next()
                                .ok_or("remove requires a uid")?
                                .parse::<Uid>()
                                .map_err(|_| String::from("invalid uid"))?;
                            state.remove_member(room, uid)?;
                        }
                        "mode" => {
                            let mode = words
                                .next()
                                .and_then(RoomMode::parse)
                                .ok_or("mode requires public|private")?;
                            state.set_mode(room, mode)?;
                        }
                        other => return Err(format!("unknown ctl verb: {other}")),
                    }
                }
            }
            ChatNode::RoomPost(room) => {
                if offset != 0 {
                    return Err(String::from("bad offset"));
                }
                state.append(principal, room, &text)?;
            }
            _ => return Err(String::from("permission denied")),
        }
        Ok(data.len() as u32)
    }

    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> P9Result<()> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let principal = aux.principal;
        if principal.is_anonymous() {
            return Err(String::from("permission denied"));
        }
        Err(String::from("remove prohibited"))
    }

    fn stat(&mut self, fid: &Fid<Self::Aux>) -> P9Result<Stat> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let node = aux.node.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let state = self.state();
        let principal = aux.principal;
        if principal.is_anonymous() {
            return Err(String::from("permission denied"));
        }
        if let Some(room) = node.room()
            && !state.room_walkable(principal, room)
        {
            return Err(String::from("permission denied"));
        }
        Ok(self.stat_record(&state, node, principal))
    }

    fn volatility(&self, _fid: &Fid<Self::Aux>) -> VolatilityClass {
        // Every chat node reflects shared live state: transcripts grow and
        // listings/metadata change with posts, membership and room edits.
        VolatilityClass::Volatile
    }

    fn stream_marked(&self, fid: &Fid<Self::Aux>) -> bool {
        matches!(
            fid.aux.as_ref().and_then(|aux| aux.node.as_ref()),
            Some(ChatNode::RoomLog(_))
        )
    }

    fn stream_open(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        flags: u16,
        _offset: u64,
    ) -> P9Result<u32> {
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.as_ref())
            .cloned()
            .ok_or_else(|| String::from("unknown fid"))?;
        if !matches!(node, ChatNode::RoomLog(_)) {
            return Err(String::from("stream not supported"));
        }
        if flags & STREAM_OPEN_READ == 0 {
            return Err(String::from("stream is not open for reading"));
        }
        Ok(STREAM_CREDIT_WINDOW)
    }

    fn stream_read(
        &mut self,
        fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        offset: u64,
        count: u32,
        deadline_ns: Option<u64>,
    ) -> P9Result<Vec<u8>> {
        let aux = fid.aux.as_ref().ok_or_else(|| String::from("unknown fid"))?;
        let node = aux.node.clone().ok_or_else(|| String::from("unknown fid"))?;
        let principal = aux.principal;
        if principal.is_anonymous() {
            return Err(String::from("permission denied"));
        }
        let ChatNode::RoomLog(room) = node else {
            let offset = i64::try_from(offset).map_err(|_| String::from("bad offset"))?;
            let mut buf = vec![0u8; count as usize];
            let n = self.read(fid, offset, &mut buf)?;
            buf.truncate(n);
            return Ok(buf);
        };
        let started = Instant::now();
        let budget = deadline_ns.map(Duration::from_nanos);
        loop {
            let state = self.state();
            if !state.room_readable(principal, &room) {
                return Err(String::from("permission denied"));
            }
            let bytes = room_log_bytes(&state, principal, &room)
                .map_err(|_| String::from("permission denied"))?;
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            if start < bytes.len() {
                let end = start.saturating_add(count as usize).min(bytes.len());
                return Ok(bytes[start..end].to_vec());
            }
            let Some(budget) = budget else {
                return Ok(Vec::new());
            };
            let remaining = budget.checked_sub(started.elapsed()).unwrap_or(Duration::ZERO);
            if remaining.is_zero() {
                return Ok(Vec::new());
            }
            let changed = Arc::clone(&state.changed);
            let (state, _) = changed
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            drop(state);
        }
    }

    fn stream_credit(
        &mut self,
        _fid: &mut Fid<Self::Aux>,
        _stream_id: u32,
        count: u32,
    ) -> P9Result<u32> {
        Ok(if count == 0 { STREAM_CREDIT_WINDOW } else { count.min(STREAM_CREDIT_WINDOW) })
    }

    fn stream_fin(&mut self, _fid: &mut Fid<Self::Aux>, _stream_id: u32) -> P9Result<()> {
        Ok(())
    }
}

impl ChatServer {
    fn qid(&self, node: &ChatNode, _principal: Principal) -> Qid {
        let state = self.state();
        self.qid_with(&state, node)
    }

    fn qid_with(&self, state: &ChatState, node: &ChatNode) -> Qid {
        let (kind, vers, path) = match node {
            ChatNode::Root => (Qid::QTDIR, 1, 1),
            ChatNode::Ctl => (Qid::QTFILE, 1, 2),
            ChatNode::RoomDir(room) => {
                let index = state.rooms.keys().position(|name| name == room).unwrap_or(0);
                let vers = state.rooms.get(room).map(|r| r.messages.len() as u32).unwrap_or(0);
                (Qid::QTDIR, vers, 0x1_0000 + (index as u64) * 0x100)
            }
            ChatNode::RoomCtl(room) => {
                let index = state.rooms.keys().position(|name| name == room).unwrap_or(0);
                (Qid::QTFILE, 1, 0x1_0001 + (index as u64) * 0x100)
            }
            ChatNode::RoomLog(room) => {
                let index = state.rooms.keys().position(|name| name == room).unwrap_or(0);
                let vers = state.rooms.get(room).map(|r| r.messages.len() as u32).unwrap_or(0);
                (Qid::QTFILE, vers, 0x1_0002 + (index as u64) * 0x100)
            }
            ChatNode::RoomPost(room) => {
                let index = state.rooms.keys().position(|name| name == room).unwrap_or(0);
                (Qid::QTFILE, 1, 0x1_0003 + (index as u64) * 0x100)
            }
            ChatNode::RoomMembers(room) => {
                let index = state.rooms.keys().position(|name| name == room).unwrap_or(0);
                (Qid::QTFILE, 1, 0x1_0004 + (index as u64) * 0x100)
            }
        };
        Qid::new(kind, vers, path)
    }

    fn stat_record(&self, state: &ChatState, node: &ChatNode, principal: Principal) -> Stat {
        let qid = self.qid_with(state, node);
        let dir = node.is_dir();
        let length = match node {
            ChatNode::Ctl => {
                state
                    .rooms
                    .values()
                    .filter(|r| state.room_readable(principal, &r.info.name))
                    .count() as i64
                    * 64
            }
            ChatNode::RoomCtl(room) => room_ctl_text(state, principal, room).len() as i64,
            ChatNode::RoomLog(room) => state
                .rooms
                .get(room)
                .map(|r| r.messages.iter().map(|m| m.encode().len()).sum::<usize>() as i64)
                .unwrap_or(0),
            ChatNode::RoomPost(_) => 0,
            ChatNode::RoomMembers(room) => members_text(state, room).len() as i64,
            _ => 0,
        };
        Stat {
            qid,
            mode: if dir { DMDIR | 0o755 } else { 0o660 },
            atime: 0,
            mtime: 0,
            length,
            name: node.name().into_bytes(),
            uid: b"chat".to_vec(),
            gid: node.room().unwrap_or("chat").as_bytes().to_vec(),
            muid: b"chat".to_vec(),
            ..Stat::default()
        }
    }
}

fn set_node(fid: &mut Fid<ChatAux>, node: ChatNode) {
    if let Some(aux) = &mut fid.aux {
        aux.node = Some(node);
    }
}

fn room_ctl_text(state: &ChatState, principal: Principal, room: &str) -> String {
    let readable = state.room_readable(principal, room);
    let postable = state.room_postable(principal, room);
    let Some(room_state) = state.rooms.get(room) else { return String::new() };
    format!(
        "room {}\nmode {}\nowner {} ({})\nmembers {}\nposts {}\ncan_read {}\ncan_post {}\n",
        room_state.info.name,
        room_state.info.mode.as_str(),
        room_state.info.owner,
        crate::model::name_for_uid(room_state.info.owner),
        room_state.members.len(),
        room_state.messages.len(),
        u8::from(readable),
        u8::from(postable)
    )
}

fn members_text(state: &ChatState, room: &str) -> String {
    let Some(room_state) = state.rooms.get(room) else { return String::new() };
    let mut out = String::new();
    for (uid, perms) in &room_state.members {
        let rights = match (perms.read, perms.post) {
            (true, true) => "both",
            (true, false) => "read",
            (false, true) => "post",
            (false, false) => "none",
        };
        out.push_str(&format!("uid {} {} {rights}\n", uid, crate::model::name_for_uid(*uid)));
    }
    out
}

fn room_log_bytes(
    state: &ChatState,
    principal: Principal,
    room: &str,
) -> Result<Vec<u8>, String> {
    let mut text = String::new();
    for message in state.transcript(principal, room)? {
        text.push_str(&message.encode());
    }
    Ok(text.into_bytes())
}

fn slice_at(data: &[u8], offset: i64, count: usize) -> Vec<u8> {
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    if offset >= data.len() {
        return Vec::new();
    }
    data[offset..(offset + count).min(data.len())].to_vec()
}
