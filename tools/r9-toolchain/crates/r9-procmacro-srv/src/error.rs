#![forbid(unsafe_code)]

use std::fmt;
use std::io;

/// Stable error codes carried by an error response.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    UnsupportedProtocol,
    UnknownMacro,
    InvalidInput,
    ExpansionFailed,
    UnsupportedOperation,
    Internal,
}

impl ErrorCode {
    pub const fn as_u8(self) -> u8 {
        match self {
            ErrorCode::UnsupportedProtocol => 1,
            ErrorCode::UnknownMacro => 2,
            ErrorCode::InvalidInput => 3,
            ErrorCode::ExpansionFailed => 4,
            ErrorCode::UnsupportedOperation => 5,
            ErrorCode::Internal => 6,
        }
    }

    pub const fn from_u8(byte: u8) -> Option<ErrorCode> {
        match byte {
            1 => Some(ErrorCode::UnsupportedProtocol),
            2 => Some(ErrorCode::UnknownMacro),
            3 => Some(ErrorCode::InvalidInput),
            4 => Some(ErrorCode::ExpansionFailed),
            5 => Some(ErrorCode::UnsupportedOperation),
            6 => Some(ErrorCode::Internal),
            _ => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            ErrorCode::UnsupportedProtocol => "unsupported-protocol",
            ErrorCode::UnknownMacro => "unknown-macro",
            ErrorCode::InvalidInput => "invalid-input",
            ErrorCode::ExpansionFailed => "expansion-failed",
            ErrorCode::UnsupportedOperation => "unsupported-operation",
            ErrorCode::Internal => "internal",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// An expansion failure reported by a [`crate::server::MacroServer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerError {
    pub code: ErrorCode,
    pub message: String,
}

impl ServerError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        ServerError { code, message: message.into() }
    }

    pub fn unknown_macro(macro_name: &str) -> Self {
        Self::new(ErrorCode::UnknownMacro, format!("unknown macro: {macro_name}"))
    }

    pub fn invalid_input(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidInput, message)
    }

    pub fn expansion_failed(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::ExpansionFailed, message)
    }

    pub fn unsupported_operation(macro_name: &str) -> Self {
        Self::new(
            ErrorCode::UnsupportedOperation,
            format!("macro does not support this operation: {macro_name}"),
        )
    }
}

impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ServerError {}

/// Errors from framing, protocol decoding, transport I/O or a remote server.
#[derive(Debug)]
pub enum RpcError {
    Eof,
    TruncatedFrame { expected: usize, actual: usize },
    FrameTooLarge { len: usize, max: usize },
    Protocol(String),
    Io(io::Error),
    VersionMismatch { expected: u16, found: u16 },
    Remote { code: ErrorCode, message: String },
    Spawn(io::Error),
    Process(String),
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RpcError::Eof => f.write_str("unexpected end of stream"),
            RpcError::TruncatedFrame { expected, actual } => {
                write!(f, "truncated frame: expected {expected} bytes, got {actual}")
            }
            RpcError::FrameTooLarge { len, max } => {
                write!(f, "frame length {len} exceeds limit {max}")
            }
            RpcError::Protocol(message) => write!(f, "protocol error: {message}"),
            RpcError::Io(err) => write!(f, "I/O error: {err}"),
            RpcError::VersionMismatch { expected, found } => {
                write!(f, "protocol version mismatch: expected {expected}, got {found}")
            }
            RpcError::Remote { code, message } => {
                write!(f, "remote {code}: {message}")
            }
            RpcError::Spawn(err) => write!(f, "failed to spawn macro server: {err}"),
            RpcError::Process(message) => write!(f, "process error: {message}"),
        }
    }
}

impl std::error::Error for RpcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            RpcError::Io(err) | RpcError::Spawn(err) => Some(err),
            _ => None,
        }
    }
}

impl From<io::Error> for RpcError {
    fn from(err: io::Error) -> Self {
        RpcError::Io(err)
    }
}

impl From<ServerError> for RpcError {
    fn from(err: ServerError) -> Self {
        RpcError::Remote { code: err.code, message: err.message }
    }
}
