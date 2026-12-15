//! Versioned `svc/desktop.cfg` text codec (design §3.2, `CONTRACT.md`).

use crate::settings::DesktopSettings;

pub const WIRE_VERSION: u32 = 1;
pub const MAX_FILE_BYTES: usize = 64 * 1024;

/// Pre-existing launch metadata; reload never replays launches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaunchMeta {
    pub vdbar: bool,
    pub workspaces: u32,
    pub autolaunch: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopFile {
    pub launch: LaunchMeta,
    pub settings: DesktopSettings,
    /// True when decoded from a headerless pre-v1 file.
    pub legacy: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    TooLarge,
    InvalidUtf8,
    CarriageReturn,
    UnsupportedVersion(String),
    MissingEquals { line: usize },
    BadEscape { line: usize },
    UnknownKey { line: usize, key: String },
    DuplicateKey { line: usize, key: String },
    MissingKey(&'static str),
    BadValue { line: usize, key: String },
    /// Decoded values failed `settings::validate`.
    Invalid(crate::DesktopError),
}

/// Deterministic bytes; same input → same output on every host.
pub fn encode(file: &DesktopFile) -> Result<Vec<u8>, CodecError> {
    let _ = file;
    todo!("A1")
}

pub fn decode(bytes: &[u8]) -> Result<DesktopFile, CodecError> {
    let _ = bytes;
    todo!("A1")
}
