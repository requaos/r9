//! RON message model pinned to minimega commit `3284a63`.
//!
//! The field names and wire shapes mirror `internal/ron/{message,command,file,client}.go`
//! and `pkg/minilog/level.go` at that commit.  The gob transport lives in
//! [`crate::ron_gob`].

use std::collections::BTreeMap;

/// The three bytes exchanged at both ends of the RON handshake.
pub const RON_MAGIC: &[u8; 3] = b"RON";
/// Message (`Message.Version`) version this implementation speaks.
pub const RON_VERSION: &str = "v1";
/// `ron.PART_SIZE` (102400 bytes) used for file chunks.
pub const PART_SIZE: usize = 102_400;

pub const MESSAGE_COMMAND: i64 = 0;
pub const MESSAGE_CLIENT: i64 = 1;
pub const MESSAGE_TUNNEL: i64 = 2;
pub const MESSAGE_FILE: i64 = 3;
pub const MESSAGE_PIPE: i64 = 4;
pub const MESSAGE_UFS: i64 = 5;
pub const MESSAGE_HEARTBEAT: i64 = 6;

/// `ron.Message` (`internal/ron/message.go`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub msg_type: i64,
    pub uuid: String,
    pub error: String,
    pub commands: BTreeMap<i64, Command>,
    pub client: Option<Client>,
    pub file: Option<File>,
    pub tunnel: Vec<u8>,
    pub pipe: String,
    pub pipe_mode: i64,
    pub pipe_data: String,
    pub ufs_mode: i64,
    pub version: String,
}

impl Message {
    pub fn new(msg_type: i64) -> Self {
        Self { msg_type, ..Self::default() }
    }
}

/// `ron.Command` (`internal/ron/command.go`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Command {
    pub id: i64,
    pub serial: u64,
    pub background: bool,
    pub command: Vec<String>,
    pub files_send: Vec<String>,
    pub files_recv: Vec<String>,
    pub conn_test: Option<ConnTest>,
    pub pid: i64,
    pub kill_all: String,
    pub level: Option<i64>,
    pub filter: Option<Filter>,
    pub checked_in: Vec<String>,
    pub issued: i64,
    pub prefix: String,
    pub once: bool,
    pub stdin: String,
    pub stdout: String,
    pub stderr: String,
    pub session: String,
    pub timeout: i64,
}

/// `ron.Filter` (`internal/ron/command.go`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    pub uuid: String,
    pub hostname: String,
    pub arch: String,
    pub os: String,
    pub mac: String,
    pub ip: String,
    pub tags: BTreeMap<String, String>,
}

/// `ron.ConnTest` (`internal/ron/command.go`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnTest {
    pub endpoint: String,
    pub wait: i64,
    pub packet: Vec<u8>,
}

/// `ron.Response` (`internal/ron/command.go`).  Stdout/Stderr are Go
/// strings on the wire but are kept as raw bytes so binary command output
/// survives round trips.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Response {
    pub id: i64,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub exit_code: i64,
    pub record_exit_code: bool,
}

/// `ron.Client` (`internal/ron/client.go`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Client {
    pub uuid: String,
    pub arch: String,
    pub os: String,
    pub version: String,
    pub hostname: String,
    pub ips: Vec<String>,
    pub macs: Vec<String>,
    pub capabilities: Vec<String>,
    pub sha256: String,
    pub processes: BTreeMap<i64, Process>,
    pub tags: BTreeMap<String, String>,
    pub responses: Vec<Response>,
    pub last_command_id: i64,
}

/// `ron.Process` (`internal/ron/ron.go`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Process {
    pub pid: i64,
    pub command: Vec<String>,
}

/// `ron.File` (`internal/ron/file.go`).  `data` distinguishes an absent
/// (nil) Go slice from a present zero-length chunk; a client file request
/// has `data == None` and `offset == 0`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct File {
    pub id: i64,
    pub name: String,
    pub perm: u32,
    pub update: bool,
    pub data: Option<Vec<u8>>,
    pub offset: i64,
    pub eof: bool,
    pub size: i64,
    pub hash: String,
    pub unchanged: bool,
}

/// Go's `majorVersion` from `internal/ron/version.go`.
pub fn major_version(version: &str) -> i64 {
    let stripped = version.trim_start_matches(['v', 'V']);
    let first = stripped.split('.').next().unwrap_or("");
    first.parse::<i64>().unwrap_or(0)
}
