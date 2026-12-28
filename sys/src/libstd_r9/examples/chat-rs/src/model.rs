#![forbid(unsafe_code)]

//! Shared chat identities, rooms and transcript records.
//!
//! The log wire record is one tab-separated line:
//! `id \t uid \t sender \t seconds \t escaped-body`.  Newlines, tabs and
//! backslashes in the body are escaped so a Markdown code fence survives a
//! line-framed 9P append.

use std::collections::BTreeSet;
use std::fmt;

use crypto::identity::Uid;

/// An explicit mesh identity presented to the chat server.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Principal {
    /// The Tier-0 anonymous principal; no numeric sentinel exists.
    Anonymous,
    /// An authenticated full-width user identity.
    User { uid: Uid },
}

impl Default for Principal {
    fn default() -> Self {
        Self::anonymous()
    }
}

impl Principal {
    /// A native principal with no external claims.
    pub const fn native(uid: Uid) -> Self {
        Self::User { uid }
    }

    /// The Tier-0 anonymous principal.
    pub const fn anonymous() -> Self {
        Self::Anonymous
    }

    /// Whether this is the anonymous principal.
    pub const fn is_anonymous(self) -> bool {
        matches!(self, Self::Anonymous)
    }

    /// The explicit user UID, absent for anonymous.
    pub const fn uid(self) -> Option<Uid> {
        match self {
            Self::Anonymous => None,
            Self::User { uid } => Some(uid),
        }
    }

    /// Map a 9P `uname` to a principal. `uid:N` is an exact full-width UID;
    /// the suite names used by the mesh permission plan are stable; anything
    /// else hashes into the native UID range.
    pub fn from_uname(uname: &[u8]) -> Self {
        let name = String::from_utf8_lossy(uname);
        let name = name.trim();
        if name.is_empty() || matches!(name, "none" | "anon" | "anonymous") {
            return Self::anonymous();
        }
        if let Some(raw) = name.strip_prefix("uid:")
            && let Ok(uid) = raw.parse::<Uid>()
        {
            return Self::native(uid);
        }
        Self::native(uid_for_name(name))
    }
}

/// The stable UIDs from the mesh permissions plan, with a deterministic
/// full-width fallback for unknown names.
pub fn uid_for_name(name: &str) -> Uid {
    let value = match name {
        "larry" => 1001,
        "curly" => 1002,
        "moe" => 1003,
        "eve" => 1005,
        "dan" => 1006,
        "glenda" => 1000,
        _ => {
            let mut hash = 2166136261u64;
            for byte in name.as_bytes() {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(16777619);
            }
            2000 + (hash % 7000)
        }
    };
    Uid::new(value).expect("deterministic UID is nonzero")
}

/// The display name for a UID.
pub fn name_for_uid(uid: Uid) -> String {
    match uid.get() {
        1000 => String::from("glenda"),
        1001 => String::from("larry"),
        1002 => String::from("curly"),
        1003 => String::from("moe"),
        1005 => String::from("eve"),
        1006 => String::from("dan"),
        other => format!("uid:{other}"),
    }
}

/// A room's visibility policy.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum RoomMode {
    /// Every authenticated principal may read and post.
    Public,
    /// Only listed members may read or post.
    Private,
}

impl RoomMode {
    /// Parse the `/ctl` spelling.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "public" | "open" => Some(Self::Public),
            "private" | "members" => Some(Self::Private),
            _ => None,
        }
    }

    /// The `/ctl` spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Private => "private",
        }
    }
}

/// A member's per-room rights.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct MemberPerms {
    /// May walk, read the transcript and list members.
    pub read: bool,
    /// May append to `post`.
    pub post: bool,
}

impl MemberPerms {
    /// Read-only membership.
    pub const READ: Self = Self { read: true, post: false };
    /// Post-only membership.
    pub const POST: Self = Self { read: false, post: true };
    /// Full membership.
    pub const BOTH: Self = Self { read: true, post: true };

    /// Parse `read`, `post` or `both`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "read" | "reader" => Some(Self::READ),
            "post" | "writer" => Some(Self::POST),
            "both" | "rw" => Some(Self::BOTH),
            _ => None,
        }
    }
}

/// One room's metadata.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RoomInfo {
    /// The room name (also its `/mnt/chat` directory).
    pub name: String,
    /// Its visibility policy.
    pub mode: RoomMode,
    /// The principal that created it.
    pub owner: Uid,
    /// Listed members and their rights.
    pub members: BTreeSet<Uid>,
    /// The number of messages retained.
    pub messages: usize,
}

/// One transcript message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Message {
    /// The per-server monotonic id.
    pub id: u64,
    /// The room name.
    pub room: String,
    /// The sender's UID.
    pub uid: Uid,
    /// The sender's display name.
    pub sender: String,
    /// Seconds since the Unix epoch, or a server sequence.
    pub timestamp: u64,
    /// The Markdown body.
    pub body: String,
}

impl Message {
    /// The escaped log record, with its trailing newline.
    pub fn encode(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}\n",
            self.id,
            self.uid,
            self.sender,
            self.timestamp,
            escape_body(&self.body)
        )
    }
}

/// Decode one log line, if it is a record.
pub fn decode_record(line: &str) -> Option<Message> {
    let mut fields = line.splitn(5, '\t');
    let id = fields.next()?.parse().ok()?;
    let uid = fields.next()?.parse().ok()?;
    let sender = fields.next()?.to_owned();
    let timestamp = fields.next()?.parse().ok()?;
    let body = unescape_body(fields.next()?);
    Some(Message { id, room: String::new(), uid, sender, timestamp, body })
}

/// Escape a body for one tab-separated record line.
pub fn escape_body(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for ch in body.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

/// Undo [`escape_body`].
pub fn unescape_body(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// A room name is one safe path element.
pub fn valid_room_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
}

impl fmt::Display for RoomMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
