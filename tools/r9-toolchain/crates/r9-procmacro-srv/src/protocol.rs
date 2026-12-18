#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crate::codec::{Decoder, Encoder, MAX_FRAME_LEN, read_frame, write_frame};
use crate::error::{ErrorCode, RpcError};

/// Version of the wire protocol.
pub const PROTOCOL_VERSION: u16 = 1;

const TAG_VERSION_CHECK: u8 = 1;
const TAG_LIST_MACROS: u8 = 2;
const TAG_EXPAND_DERIVE: u8 = 3;
const TAG_EXPAND_ATTR: u8 = 4;
const TAG_EXPAND_FN_LIKE: u8 = 5;
const TAG_SHUTDOWN: u8 = 6;

const TAG_VERSION: u8 = 1;
const TAG_MACRO_LIST: u8 = 2;
const TAG_EXPANDED: u8 = 3;
const TAG_ERROR: u8 = 4;
const TAG_SHUTDOWN_ACK: u8 = 5;

const MIN_MACRO_INFO_LEN: usize = 5;

/// A request from the compiler-side client to a macro server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    VersionCheck { protocol: u16 },
    ListMacros,
    ExpandDerive { macro_name: String, item: String },
    ExpandAttr { macro_name: String, attribute: String, item: String },
    ExpandFnLike { macro_name: String, input: String },
    Shutdown,
}

/// A response from a macro server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Response {
    Version { protocol: u16, implementation: String },
    MacroList { macros: Vec<MacroInfo> },
    Expanded { code: String },
    Error { code: ErrorCode, message: String },
    ShutdownAck,
}

/// The kind of a macro exposed by a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacroKind {
    Derive,
    Attribute,
    FunctionLike,
}

impl MacroKind {
    pub const fn as_u8(self) -> u8 {
        match self {
            MacroKind::Derive => 1,
            MacroKind::Attribute => 2,
            MacroKind::FunctionLike => 3,
        }
    }

    pub const fn from_u8(byte: u8) -> Option<MacroKind> {
        match byte {
            1 => Some(MacroKind::Derive),
            2 => Some(MacroKind::Attribute),
            3 => Some(MacroKind::FunctionLike),
            _ => None,
        }
    }
}

/// One entry in a macro listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroInfo {
    pub name: String,
    pub kind: MacroKind,
}

/// The answer to a successful version check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionInfo {
    pub protocol: u16,
    pub implementation: String,
}

pub fn encode_request(request: &Request) -> Result<Vec<u8>, RpcError> {
    let mut enc = Encoder::new();
    match request {
        Request::VersionCheck { protocol } => {
            enc.u8(TAG_VERSION_CHECK)?;
            enc.u16(*protocol)?;
        }
        Request::ListMacros => {
            enc.u8(TAG_LIST_MACROS)?;
        }
        Request::ExpandDerive { macro_name, item } => {
            enc.u8(TAG_EXPAND_DERIVE)?;
            enc.string(macro_name)?;
            enc.string(item)?;
        }
        Request::ExpandAttr { macro_name, attribute, item } => {
            enc.u8(TAG_EXPAND_ATTR)?;
            enc.string(macro_name)?;
            enc.string(attribute)?;
            enc.string(item)?;
        }
        Request::ExpandFnLike { macro_name, input } => {
            enc.u8(TAG_EXPAND_FN_LIKE)?;
            enc.string(macro_name)?;
            enc.string(input)?;
        }
        Request::Shutdown => {
            enc.u8(TAG_SHUTDOWN)?;
        }
    }
    Ok(enc.into_bytes())
}

pub fn decode_request(payload: &[u8]) -> Result<Request, RpcError> {
    let mut dec = Decoder::new(payload);
    let tag = dec.u8()?;
    let request = match tag {
        TAG_VERSION_CHECK => Request::VersionCheck { protocol: dec.u16()? },
        TAG_LIST_MACROS => Request::ListMacros,
        TAG_EXPAND_DERIVE => {
            Request::ExpandDerive { macro_name: dec.string()?, item: dec.string()? }
        }
        TAG_EXPAND_ATTR => Request::ExpandAttr {
            macro_name: dec.string()?,
            attribute: dec.string()?,
            item: dec.string()?,
        },
        TAG_EXPAND_FN_LIKE => {
            Request::ExpandFnLike { macro_name: dec.string()?, input: dec.string()? }
        }
        TAG_SHUTDOWN => Request::Shutdown,
        other => {
            return Err(RpcError::Protocol(format!("unknown request tag: {other}")));
        }
    };
    dec.finish()?;
    Ok(request)
}

pub fn encode_response(response: &Response) -> Result<Vec<u8>, RpcError> {
    let mut enc = Encoder::new();
    match response {
        Response::Version { protocol, implementation } => {
            enc.u8(TAG_VERSION)?;
            enc.u16(*protocol)?;
            enc.string(implementation)?;
        }
        Response::MacroList { macros } => {
            enc.u8(TAG_MACRO_LIST)?;
            let count = u32::try_from(macros.len())
                .map_err(|_| RpcError::FrameTooLarge { len: macros.len(), max: MAX_FRAME_LEN })?;
            enc.u32(count)?;
            for info in macros {
                enc.string(&info.name)?;
                enc.u8(info.kind.as_u8())?;
            }
        }
        Response::Expanded { code } => {
            enc.u8(TAG_EXPANDED)?;
            enc.string(code)?;
        }
        Response::Error { code, message } => {
            enc.u8(TAG_ERROR)?;
            enc.u8(code.as_u8())?;
            enc.string(message)?;
        }
        Response::ShutdownAck => {
            enc.u8(TAG_SHUTDOWN_ACK)?;
        }
    }
    Ok(enc.into_bytes())
}

pub fn decode_response(payload: &[u8]) -> Result<Response, RpcError> {
    let mut dec = Decoder::new(payload);
    let tag = dec.u8()?;
    let response = match tag {
        TAG_VERSION => Response::Version { protocol: dec.u16()?, implementation: dec.string()? },
        TAG_MACRO_LIST => {
            let raw_count = dec.u32()?;
            let count = usize::try_from(raw_count)
                .map_err(|_| RpcError::Protocol(String::from("macro count out of range")))?;
            if count > dec.remaining() / MIN_MACRO_INFO_LEN {
                return Err(RpcError::Protocol(format!(
                    "macro count {count} exceeds payload capacity"
                )));
            }
            let mut macros = Vec::with_capacity(count);
            for _ in 0..count {
                let name = dec.string()?;
                let kind_byte = dec.u8()?;
                let kind = MacroKind::from_u8(kind_byte).ok_or_else(|| {
                    RpcError::Protocol(format!("unknown macro kind: {kind_byte}"))
                })?;
                macros.push(MacroInfo { name, kind });
            }
            Response::MacroList { macros }
        }
        TAG_EXPANDED => Response::Expanded { code: dec.string()? },
        TAG_ERROR => {
            let code_byte = dec.u8()?;
            let code = ErrorCode::from_u8(code_byte)
                .ok_or_else(|| RpcError::Protocol(format!("unknown error code: {code_byte}")))?;
            Response::Error { code, message: dec.string()? }
        }
        TAG_SHUTDOWN_ACK => Response::ShutdownAck,
        other => {
            return Err(RpcError::Protocol(format!("unknown response tag: {other}")));
        }
    };
    dec.finish()?;
    Ok(response)
}

pub fn read_request<R: Read>(reader: &mut R) -> Result<Request, RpcError> {
    let payload = read_frame(reader)?;
    decode_request(&payload)
}

pub fn write_response<W: Write>(writer: &mut W, response: &Response) -> Result<(), RpcError> {
    let payload = encode_response(response)?;
    write_frame(writer, &payload)
}
