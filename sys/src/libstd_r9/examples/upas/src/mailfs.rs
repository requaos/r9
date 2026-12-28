//! The Plan 9 `upas/fs` filesystem: `/mail/fs/mbox/{ctl,<n>/...}`.

use std::path::Path;

use crypto::identity::{Principal, Uid};
use ds::idset64::IdSet64;
use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};
use r9_rbac::{
    DecodedPolicy, PermMask, PolicyScopeIndex, ResolvedPrincipalCtx,
};

use crate::rfc5322::{Mbox, Message};

/// An explicit caller identity: anonymous or a full-width user with its
/// explicit provider slot.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Caller {
    Anonymous,
    User { provider_slot: u16, uid: Uid },
}

impl Caller {
    pub fn principal(self) -> Principal {
        match self {
            Self::Anonymous => Principal::Anonymous,
            Self::User { uid, .. } => Principal::User(crypto::identity::Domain([0u8; 16]), uid),
        }
    }
}

/// Maps a 9P `uname` to the caller identity the policy evaluates.
pub type PrincipalResolver = fn(&[u8]) -> Caller;

/// The default persona mapping. Unknown names, anonymous names, zero or
/// malformed UIDs resolve to explicit [`Caller::Anonymous`].
pub fn default_principal(uname: &[u8]) -> Caller {
    let Ok(text) = std::str::from_utf8(uname) else {
        return Caller::Anonymous;
    };
    let text = text.trim();
    if text.is_empty() || matches!(text, "anon" | "none" | "anonymous") {
        return Caller::Anonymous;
    }
    if let Some(rest) = text.strip_prefix("federated:") {
        let mut parts = rest.split(':');
        let Some(slot) = parts.next().and_then(|value| value.parse::<u16>().ok()) else {
            return Caller::Anonymous;
        };
        let Some(uid) = parts.next().and_then(|value| value.parse::<Uid>().ok()) else {
            return Caller::Anonymous;
        };
        if slot == 0 || parts.next().is_some() {
            return Caller::Anonymous;
        }
        return Caller::User { provider_slot: slot, uid };
    }
    let rest = text.strip_prefix("native:").or_else(|| text.strip_prefix("uid:")).unwrap_or(text);
    let named = match rest {
        "glenda" => Some(1000),
        "larry" => Some(1001),
        "curly" => Some(1002),
        "moe" => Some(1003),
        "bob" => Some(1004),
        "eve" => Some(1005),
        "dan" => Some(1006),
        _ => None,
    };
    let uid = match named {
        Some(uid) => match Uid::new(uid) {
            Ok(uid) => uid,
            Err(_) => return Caller::Anonymous,
        },
        None => match rest.parse::<Uid>() {
            Ok(uid) => uid,
            Err(_) => return Caller::Anonymous,
        },
    };
    Caller::User { provider_slot: 0, uid }
}

/// A file in a message or MIME-part directory.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MailFile {
    /// Decoded headers.
    Header,
    /// Decoded body text.
    Body,
    /// The whole raw message.
    Raw,
    /// Raw headers.
    RawHeader,
    /// Raw body.
    RawBody,
    /// A one-line summary.
    Info,
    /// The decoded `Subject`.
    Subject,
    /// The decoded `From`.
    From,
    /// The decoded `To`.
    To,
    /// The decoded `Date`.
    Date,
    /// A `From ` separator line.
    UnixHeader,
}

impl MailFile {
    fn name(self) -> &'static str {
        match self {
            Self::Header => "header",
            Self::Body => "body",
            Self::Raw => "raw",
            Self::RawHeader => "rawheader",
            Self::RawBody => "rawbody",
            Self::Info => "info",
            Self::Subject => "subject",
            Self::From => "from",
            Self::To => "to",
            Self::Date => "date",
            Self::UnixHeader => "unixheader",
        }
    }

    fn code(self) -> u64 {
        match self {
            Self::Header => 0,
            Self::Body => 1,
            Self::Raw => 2,
            Self::RawHeader => 3,
            Self::RawBody => 4,
            Self::Info => 5,
            Self::Subject => 6,
            Self::From => 7,
            Self::To => 8,
            Self::Date => 9,
            Self::UnixHeader => 10,
        }
    }

    fn all() -> [MailFile; 11] {
        [
            Self::Header,
            Self::Body,
            Self::Raw,
            Self::RawHeader,
            Self::RawBody,
            Self::Info,
            Self::Subject,
            Self::From,
            Self::To,
            Self::Date,
            Self::UnixHeader,
        ]
    }
}

/// A node in `/mail/fs`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MailNode {
    /// The filesystem root.
    Root,
    /// The mailbox directory.
    Mbox,
    /// The mailbox control file.
    Ctl,
    /// One message directory (zero-based).
    Msg(usize),
    /// One file in a message directory.
    MsgFile(usize, MailFile),
    /// One MIME part directory: message index and zero-based part path.
    Part {
        /// The message index.
        msg: usize,
        /// The part indices from the top-level multipart down.
        path: Vec<usize>,
    },
    /// One file in a MIME part directory.
    PartFile {
        /// The message index.
        msg: usize,
        /// The part indices.
        path: Vec<usize>,
        /// The file.
        file: MailFile,
    },
}

impl MailNode {
    /// The last path element.
    pub fn name(&self) -> String {
        match self {
            Self::Root => String::from("/"),
            Self::Mbox => String::from("mbox"),
            Self::Ctl => String::from("ctl"),
            Self::Msg(index) => (index + 1).to_string(),
            Self::MsgFile(_, file) => file.name().to_owned(),
            Self::Part { path, .. } => path.last().map(|index| index + 1).unwrap_or(0).to_string(),
            Self::PartFile { file, .. } => file.name().to_owned(),
        }
    }

    /// Whether the node is a directory.
    pub fn is_dir(&self) -> bool {
        matches!(self, Self::Root | Self::Mbox | Self::Msg(_) | Self::Part { .. })
    }

    fn path(&self) -> u64 {
        match self {
            Self::Root => 1,
            Self::Mbox => 2,
            Self::Ctl => 3,
            Self::Msg(index) => ((*index as u64) + 1) << 16 | 0x10,
            Self::MsgFile(index, file) => ((*index as u64) + 1) << 16 | (0x20 + file.code()),
            Self::Part { msg, path } => part_key(*msg, path),
            Self::PartFile { msg, path, file } => part_key(*msg, path) | (0x100 + file.code()),
        }
    }
}

fn part_key(msg: usize, path: &[usize]) -> u64 {
    let mut key = ((msg as u64) + 1) << 40;
    for &index in path {
        key = key.wrapping_mul(31).wrapping_add(index as u64 + 1);
    }
    key
}

/// One message held by the mailbox.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MailMessage {
    /// The message exactly as it arrived.
    pub raw: Vec<u8>,
    /// The parsed message.
    pub message: Message,
}

impl MailMessage {
    /// Parse a raw message.
    pub fn parse(raw: &[u8]) -> Self {
        Self { raw: raw.to_vec(), message: Message::parse(raw) }
    }
}

/// The mailbox behind `/mail/fs/mbox`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mailbox {
    /// The mailbox's display name.
    pub name: String,
    /// Messages in delivery order.
    pub messages: Vec<MailMessage>,
    /// Whether `open` has succeeded.
    pub active: bool,
}

impl Default for Mailbox {
    fn default() -> Self {
        Self { name: String::from("mbox"), messages: Vec::new(), active: false }
    }
}

impl Mailbox {
    /// An empty mailbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// A mailbox from `mbox` bytes.
    pub fn from_mbox(bytes: &[u8]) -> Self {
        let mbox = Mbox::parse(bytes);
        let messages = mbox
            .messages
            .into_iter()
            .map(|entry| MailMessage { raw: entry.message.raw(), message: entry.message })
            .collect();
        Self { name: String::from("mbox"), messages, active: true }
    }

    /// Delete one zero-based message.
    pub fn delete(&mut self, index: usize) -> bool {
        if index < self.messages.len() {
            self.messages.remove(index);
            true
        } else {
            false
        }
    }

    /// The parsed message at a zero-based index.
    pub fn message(&self, index: usize) -> Option<&Message> {
        self.messages.get(index).map(|entry| &entry.message)
    }

    /// The `From ` line for a message, reconstructed when the source had none.
    pub fn unix_header(&self, index: usize) -> String {
        let Some(message) = self.message(index) else { return String::new() };
        let from = message.from().unwrap_or_else(|| String::from("MAILER-DAEMON"));
        let date = message.date().unwrap_or_default();
        format!("From {from} {date}\n")
    }

    /// A MIME part, following zero-based indices from the top-level parts.
    pub fn part(&self, message: usize, path: &[usize]) -> Option<Message> {
        let mut current = self.message(message)?.clone();
        for &index in path {
            current = current.parts().into_iter().nth(index)?;
        }
        Some(current)
    }

    /// The number of immediate MIME parts of a message.
    pub fn part_count(&self, message: usize) -> usize {
        self.message(message).map(|message| message.parts().len()).unwrap_or(0)
    }
}

/// The handler's per-fid state.
#[derive(Clone, Debug, Default)]
pub struct UpasAux {
    /// Where the fid points.
    pub node: Option<MailNode>,
    /// Whether `Topen` succeeded.
    pub opened: bool,
    /// The UID resolved at attach, or `None` without a policy.
    pub principal: Option<Caller>,
}

struct RbacState {
    policy: DecodedPolicy,
    resolver: PrincipalResolver,
    generation: u64,
}

/// `/mail/fs`.
pub struct MailFs {
    /// The mailbox.
    pub mailbox: Mailbox,
    rbac: Option<RbacState>,
}

impl Default for MailFs {
    fn default() -> Self {
        Self::new()
    }
}

impl MailFs {
    /// An empty mailbox.
    pub fn new() -> Self {
        Self { mailbox: Mailbox::new(), rbac: None }
    }

    /// A mailbox loaded from `mbox` bytes.
    pub fn with_mbox(bytes: &[u8]) -> Self {
        Self { mailbox: Mailbox::from_mbox(bytes), rbac: None }
    }

    /// A mailbox loaded with a policy and principal resolver.
    pub fn with_mbox_rbac(
        bytes: &[u8],
        policy: DecodedPolicy,
        resolver: PrincipalResolver,
    ) -> Self {
        let mut fs = Self::with_mbox(bytes);
        fs.attach_rbac(policy, resolver);
        fs
    }

    /// Attach a policy to an existing mailbox.
    pub fn attach_rbac(&mut self, policy: DecodedPolicy, resolver: PrincipalResolver) -> u64 {
        self.rbac = Some(RbacState { policy, resolver, generation: 1 });
        1
    }

    /// Atomically replace the policy.  A lower `policy_seq` is refused.
    pub fn reload_policy(&mut self, policy: DecodedPolicy) -> P9Result<u64> {
        let state = self.rbac.as_mut().ok_or_else(|| String::from("no policy attached"))?;
        if policy.header.policy_seq < state.policy.header.policy_seq {
            return Err(format!(
                "stale rbac policy {} < {}",
                policy.header.policy_seq, state.policy.header.policy_seq
            ));
        }
        state.policy = policy;
        state.generation = state.generation.saturating_add(1);
        Ok(state.generation)
    }

    pub fn policy(&self) -> Option<&DecodedPolicy> {
        self.rbac.as_ref().map(|state| &state.policy)
    }

    pub fn policy_generation(&self) -> Option<u64> {
        self.rbac.as_ref().map(|state| state.generation)
    }

    /// Load an `mbox` from the host filesystem.
    pub fn load_mbox(&mut self, path: &str) -> std::io::Result<()> {
        let bytes = std::fs::read(path)?;
        self.mailbox = Mailbox::from_mbox(&bytes);
        if let Some(name) = Path::new(path).file_name().and_then(|name| name.to_str()) {
            self.mailbox.name = name.to_owned();
        }
        Ok(())
    }

    fn mailbox_path(&self) -> String {
        let name = if self.mailbox.name.is_empty() { "mbox" } else { &self.mailbox.name };
        format!("/mail/fs/{name}")
    }

    fn node_path(&self, node: &MailNode) -> String {
        let root = self.mailbox_path();
        match node {
            MailNode::Root => String::from("/mail/fs"),
            MailNode::Mbox => root,
            MailNode::Ctl => format!("{root}/ctl"),
            MailNode::Msg(index) => format!("{root}/{}", index + 1),
            MailNode::MsgFile(index, file) => format!("{root}/{}/{}", index + 1, file.name()),
            MailNode::Part { msg, path } => {
                let mut out = format!("{root}/{}", msg + 1);
                for index in path {
                    out.push_str(&format!("/{}", index + 1));
                }
                out
            }
            MailNode::PartFile { msg, path, file } => {
                let mut out = format!("{root}/{}", msg + 1);
                for index in path {
                    out.push_str(&format!("/{}", index + 1));
                }
                out.push('/');
                out.push_str(file.name());
                out
            }
        }
    }

    fn resolve_ctx(&self, caller: Caller) -> Option<ResolvedPrincipalCtx> {
        let policy = self.policy()?;
        match caller {
            Caller::Anonymous => Some(policy.resolve_anonymous()),
            Caller::User { provider_slot, uid } => {
                policy.resolve_principal(provider_slot, uid, &IdSet64::new())
            }
        }
    }

    fn permits(&self, caller: Caller, path: &str, need: PermMask) -> bool {
        if self.rbac.is_none() {
            return true;
        }
        let Some(policy) = self.policy() else { return false };
        let Some(ctx) = self.resolve_ctx(caller) else { return false };
        let index = PolicyScopeIndex::new(policy);
        for scope in scopes_along(policy, path) {
            if !ctx.evaluate_scope(&index, scope).contains(PermMask::WALK) {
                return false;
            }
        }
        ctx.evaluate_scope(&index, scope_for(policy, path)).contains(need)
    }

    fn authorize(&self, caller: Caller, path: &str, need: PermMask) -> P9Result<()> {
        if self.permits(caller, path, need) {
            Ok(())
        } else {
            Err(String::from("permission denied"))
        }
    }

    fn principal(&self, fid: &Fid<UpasAux>) -> P9Result<Caller> {
        if self.rbac.is_none() {
            return Ok(Caller::Anonymous);
        }
        fid.aux
            .as_ref()
            .and_then(|aux| aux.principal)
            .ok_or_else(|| String::from("permission denied"))
    }

    fn child_visible(&self, caller: Caller, child: &MailNode) -> bool {
        let need = if child.is_dir() { PermMask::WALK } else { PermMask::READ };
        self.permits(caller, &self.node_path(child), need)
    }

    fn children(&self, node: &MailNode) -> Vec<MailNode> {
        match node {
            MailNode::Root => vec![MailNode::Mbox],
            MailNode::Mbox => {
                let mut out = vec![MailNode::Ctl];
                out.extend((0..self.mailbox.messages.len()).map(MailNode::Msg));
                out
            }
            MailNode::Msg(index) => {
                let mut out: Vec<MailNode> = MailFile::all()
                    .into_iter()
                    .map(|file| MailNode::MsgFile(*index, file))
                    .collect();
                for part in 0..self.mailbox.part_count(*index) {
                    out.push(MailNode::Part { msg: *index, path: vec![part] });
                }
                out
            }
            MailNode::Part { msg, path } => {
                let mut out: Vec<MailNode> = MailFile::all()
                    .into_iter()
                    .map(|file| MailNode::PartFile { msg: *msg, path: path.clone(), file })
                    .collect();
                if let Some(part) = self.mailbox.part(*msg, path) {
                    for index in 0..part.parts().len() {
                        let mut child = path.clone();
                        child.push(index);
                        out.push(MailNode::Part { msg: *msg, path: child });
                    }
                }
                out
            }
            _ => Vec::new(),
        }
    }

    fn qid(&self, node: &MailNode) -> Qid {
        Qid::new(if node.is_dir() { Qid::QTDIR } else { Qid::QTFILE }, 1, node.path())
    }

    fn stat_of(&self, node: &MailNode) -> Stat {
        let dir = node.is_dir();
        Stat {
            qid: self.qid(node),
            mode: if dir { DMDIR | 0o755 } else { 0o444 },
            atime: 0,
            mtime: 0,
            length: if dir {
                0
            } else {
                self.node_data(node).map(|data| data.len()).unwrap_or(0) as i64
            },
            name: node.name().into_bytes(),
            uid: b"glenda".to_vec(),
            gid: b"upas".to_vec(),
            muid: b"glenda".to_vec(),
            ..Stat::default()
        }
    }

    fn node_data(&self, node: &MailNode) -> P9Result<Vec<u8>> {
        match node {
            MailNode::Ctl => {
                Ok(format!("{} {}\n", self.mailbox.name, self.mailbox.messages.len()).into_bytes())
            }
            MailNode::MsgFile(index, file) => {
                let message = self
                    .mailbox
                    .message(*index)
                    .ok_or_else(|| format!("message {} does not exist", index + 1))?;
                Ok(file_data(message, *file, &self.mailbox, *index))
            }
            MailNode::PartFile { msg, path, file } => {
                let message = self
                    .mailbox
                    .part(*msg, path)
                    .ok_or_else(|| String::from("message part does not exist"))?;
                Ok(file_data(&message, *file, &self.mailbox, *msg))
            }
            _ => Err(String::from("is a directory")),
        }
    }

    fn ctl(&mut self, principal: Caller, data: &[u8]) -> P9Result<()> {
        let text = String::from_utf8_lossy(data);
        for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
            let mut words = line.splitn(2, char::is_whitespace);
            let verb = words.next().unwrap_or("");
            let rest = words.next().unwrap_or("").trim();
            match verb {
                "open" => {
                    if rest.is_empty() || rest.contains('\0') {
                        return Err(String::from("open requires a mailbox path"));
                    }
                    if Path::new(rest)
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                    {
                        return Err(String::from("path traversal refused"));
                    }
                    if self.rbac.is_some() {
                        if !rest.starts_with('/') {
                            return Err(String::from("permission denied"));
                        }
                        self.authorize(principal, rest, PermMask::READ)?;
                        if let Some(name) = Path::new(rest).file_name().and_then(|n| n.to_str()) {
                            let target_scope = format!("/mail/fs/{name}");
                            self.authorize(principal, &target_scope, PermMask::WRITE)?;
                        }
                    }
                    self.load_mbox(rest).map_err(|err| format!("open {rest}: {err}"))?;
                }
                "close" => {
                    self.mailbox.messages.clear();
                    self.mailbox.active = false;
                }
                "delete" => {
                    let mut indices = Vec::new();
                    for token in rest.split_whitespace() {
                        let number: usize =
                            token.parse().map_err(|_| format!("bad message number: {token}"))?;
                        if number == 0 || number > self.mailbox.messages.len() {
                            return Err(format!("no message {number}"));
                        }
                        indices.push(number - 1);
                    }
                    if indices.is_empty() {
                        return Err(String::from("delete requires a message number"));
                    }
                    indices.sort_unstable();
                    indices.dedup();
                    for index in indices.into_iter().rev() {
                        self.mailbox.delete(index);
                    }
                }
                other => return Err(format!("unknown ctl verb: {other}")),
            }
        }
        Ok(())
    }
}

fn file_data(message: &Message, file: MailFile, mailbox: &Mailbox, index: usize) -> Vec<u8> {
    match file {
        MailFile::Header => message.formatted_headers().into_bytes(),
        MailFile::Body => message.text_body(),
        MailFile::Raw => message.raw(),
        MailFile::RawHeader => message.header_bytes.clone(),
        MailFile::RawBody => message.body.clone(),
        MailFile::Info => {
            let from = message.from().unwrap_or_else(|| String::from("-"));
            let date = message.date().unwrap_or_else(|| String::from("-"));
            let subject = message.subject().unwrap_or_else(|| String::from("(no subject)"));
            format!("{from} {date} {subject}\n").into_bytes()
        }
        MailFile::Subject => message.subject().unwrap_or_default().into_bytes(),
        MailFile::From => message.from().unwrap_or_default().into_bytes(),
        MailFile::To => message.to().unwrap_or_default().into_bytes(),
        MailFile::Date => message.date().unwrap_or_default().into_bytes(),
        MailFile::UnixHeader => mailbox.unix_header(index).into_bytes(),
    }
}

fn slice_at(bytes: &[u8], offset: i64, count: usize) -> P9Result<Vec<u8>> {
    let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
    if offset >= bytes.len() {
        return Ok(Vec::new());
    }
    Ok(bytes[offset..offset.saturating_add(count).min(bytes.len())].to_vec())
}

fn parent(node: &MailNode) -> MailNode {
    match node {
        MailNode::MsgFile(index, _) => MailNode::Msg(*index),
        MailNode::Part { msg, path } => {
            if path.len() <= 1 {
                MailNode::Msg(*msg)
            } else {
                MailNode::Part { msg: *msg, path: path[..path.len() - 1].to_vec() }
            }
        }
        MailNode::PartFile { msg, path, .. } => MailNode::Part { msg: *msg, path: path.clone() },
        MailNode::Msg(_) | MailNode::Ctl => MailNode::Mbox,
        MailNode::Mbox | MailNode::Root => MailNode::Root,
    }
}

impl Handler for MailFs {
    type Aux = UpasAux;

    fn name(&self) -> &str {
        "upas"
    }

    fn attach(&mut self, fid: &mut Fid<Self::Aux>, uname: &[u8], aname: &[u8]) -> P9Result<Qid> {
        let principal = self.rbac.as_ref().map(|state| (state.resolver)(uname));
        let aname = String::from_utf8_lossy(aname);
        let aname = aname.trim();
        let node = if aname.is_empty() || aname == "/" {
            MailNode::Root
        } else if aname == "mbox" {
            MailNode::Mbox
        } else {
            let number: usize = aname.parse().map_err(|_| format!("no such mailbox: {aname}"))?;
            if number == 0 || number > self.mailbox.messages.len() {
                return Err(format!("no message {number}"));
            }
            MailNode::Msg(number - 1)
        };
        if let Some(caller) = principal {
            self.authorize(caller, &self.node_path(&node), PermMask::WALK)?;
        }
        fid.aux = Some(UpasAux { node: Some(node.clone()), opened: false, principal });
        Ok(self.qid(&node))
    }

    fn clone(&mut self, from: &Fid<Self::Aux>, to: &mut Fid<Self::Aux>) -> P9Result<()> {
        if let Some(aux) = &from.aux {
            to.aux =
                Some(UpasAux { node: aux.node.clone(), opened: false, principal: aux.principal });
        }
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Self::Aux>, name: &[u8]) -> P9Result<Qid> {
        let name = String::from_utf8_lossy(name);
        let name = name.as_ref();
        let principal = self.principal(fid)?;
        let current = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| String::from("unknown fid"))?;
        if name == "." {
            self.authorize(principal, &self.node_path(&current), PermMask::WALK)?;
            return Ok(self.qid(&current));
        }
        if name == ".." {
            let parent = parent(&current);
            self.authorize(principal, &self.node_path(&parent), PermMask::WALK)?;
            set_node(fid, parent.clone());
            return Ok(self.qid(&parent));
        }
        let next = match &current {
            MailNode::Root => match name {
                "mbox" => MailNode::Mbox,
                _ => return Err(format!("file does not exist: {name}")),
            },
            MailNode::Mbox => {
                if name == "ctl" {
                    MailNode::Ctl
                } else {
                    let number: usize =
                        name.parse().map_err(|_| format!("file does not exist: {name}"))?;
                    if number == 0 || number > self.mailbox.messages.len() {
                        return Err(format!("no message {number}"));
                    }
                    MailNode::Msg(number - 1)
                }
            }
            MailNode::Msg(index) => {
                if let Some(file) = file_by_name(name) {
                    MailNode::MsgFile(*index, file)
                } else {
                    let number: usize =
                        name.parse().map_err(|_| format!("file does not exist: {name}"))?;
                    if number == 0 || number > self.mailbox.part_count(*index) {
                        return Err(format!("no message part {number}"));
                    }
                    MailNode::Part { msg: *index, path: vec![number - 1] }
                }
            }
            MailNode::Part { msg, path } => {
                if let Some(file) = file_by_name(name) {
                    MailNode::PartFile { msg: *msg, path: path.clone(), file }
                } else {
                    let number: usize =
                        name.parse().map_err(|_| format!("file does not exist: {name}"))?;
                    let part = self
                        .mailbox
                        .part(*msg, path)
                        .ok_or_else(|| String::from("message part does not exist"))?;
                    if number == 0 || number > part.parts().len() {
                        return Err(format!("no message part {number}"));
                    }
                    if path.len() >= 32 {
                        return Err(String::from("mime nesting depth exceeded"));
                    }
                    let mut child = path.clone();
                    child.push(number - 1);
                    MailNode::Part { msg: *msg, path: child }
                }
            }
            _ => return Err(String::from("not a directory")),
        };
        self.authorize(principal, &self.node_path(&next), PermMask::WALK)?;
        set_node(fid, next.clone());
        Ok(self.qid(&next))
    }

    fn open(&mut self, fid: &mut Fid<Self::Aux>, mode: u8) -> P9Result<(Qid, u32)> {
        let principal = self.principal(fid)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| String::from("unknown fid"))?;
        if mode & r9_9p::OTRUNC != 0 || (mode & 3) == r9_9p::OEXEC {
            return Err(String::from("permission denied"));
        }
        let access = mode & 3;
        let writing = access == r9_9p::OWRITE || access == r9_9p::ORDWR;
        let need = match access {
            r9_9p::OREAD => PermMask::READ,
            r9_9p::OWRITE => PermMask::WRITE,
            r9_9p::ORDWR => PermMask::READ.union(PermMask::WRITE),
            _ => return Err(String::from("permission denied")),
        };
        self.authorize(principal, &self.node_path(&node), need)?;
        if writing && node.is_dir() {
            return Err(String::from("is a directory"));
        }
        if writing && !matches!(node, MailNode::Ctl) {
            return Err(String::from("permission denied"));
        }
        if let Some(aux) = &mut fid.aux {
            aux.opened = true;
        }
        Ok((self.qid(&node), 0))
    }

    fn read(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let principal = self.principal(fid)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| String::from("unknown fid"))?;
        self.authorize(principal, &self.node_path(&node), PermMask::READ)?;
        let data = if node.is_dir() {
            let mut all = Vec::new();
            for child in self.children(&node) {
                if !self.child_visible(principal, &child) {
                    continue;
                }
                if let Some(record) = self.stat_of(&child).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            slice_at(&all, offset, buf.len())?
        } else {
            let data = self.node_data(&node)?;
            slice_at(&data, offset, buf.len())?
        };
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Self::Aux>, offset: i64, data: &[u8]) -> P9Result<u32> {
        if offset < 0 {
            return Err(String::from("bad offset"));
        }
        let principal = self.principal(fid)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| String::from("unknown fid"))?;
        self.authorize(principal, &self.node_path(&node), PermMask::WRITE)?;
        match node {
            MailNode::Ctl => {
                self.ctl(principal, data)?;
                Ok(data.len() as u32)
            }
            node if node.is_dir() => Err(String::from("is a directory")),
            _ => Err(String::from("permission denied")),
        }
    }

    fn remove(&mut self, fid: &mut Fid<Self::Aux>) -> P9Result<()> {
        let principal = self.principal(fid)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| String::from("unknown fid"))?;
        self.authorize(principal, &self.node_path(&node), PermMask::WRITE)?;
        match node {
            MailNode::Msg(index) => {
                if self.mailbox.delete(index) {
                    Ok(())
                } else {
                    Err(format!("no message {}", index + 1))
                }
            }
            _ => Err(String::from("remove prohibited")),
        }
    }

    fn stat(&mut self, fid: &Fid<Self::Aux>) -> P9Result<Stat> {
        let principal = self.principal(fid)?;
        let node = fid
            .aux
            .as_ref()
            .and_then(|aux| aux.node.clone())
            .ok_or_else(|| String::from("unknown fid"))?;
        self.authorize(principal, &self.node_path(&node), PermMask::READ)?;
        Ok(self.stat_of(&node))
    }
}

fn scope_for(policy: &DecodedPolicy, path: &str) -> u16 {
    let mut best = 0u16;
    let mut best_len = 0usize;
    for scope in &policy.scopes {
        let prefix = scope.canon_path.as_str();
        if is_scope_prefix(path, prefix) && prefix.len() >= best_len {
            best = scope.scope_id;
            best_len = prefix.len();
        }
    }
    best
}

fn is_scope_prefix(path: &str, prefix: &str) -> bool {
    prefix == "/"
        || (path.starts_with(prefix)
            && (path.len() == prefix.len() || path.as_bytes().get(prefix.len()) == Some(&b'/')))
}

fn scopes_along(policy: &DecodedPolicy, path: &str) -> Vec<u16> {
    let mut scopes = vec![scope_for(policy, "/")];
    let mut prefix = String::from("/");
    for part in path.split('/').filter(|part| !part.is_empty()) {
        if prefix != "/" {
            prefix.push('/');
        }
        prefix.push_str(part);
        let scope = scope_for(policy, &prefix);
        if scopes.last() != Some(&scope) {
            scopes.push(scope);
        }
    }
    scopes
}

fn file_by_name(name: &str) -> Option<MailFile> {
    MailFile::all().into_iter().find(|file| file.name() == name)
}

fn set_node(fid: &mut Fid<UpasAux>, node: MailNode) {
    if let Some(aux) = &mut fid.aux {
        aux.node = Some(node);
    }
}
