//! A bounds-checked, allocation-conscious Wayland wire codec.
//!
//! Wayland frames are a little-endian `object_id: u32` followed by a packed
//! `size: u16 | opcode: u16` word and a four-byte-aligned argument payload.
//! File descriptors are *not* part of the byte stream; they travel in
//! `SCM_RIGHTS` ancillary data. [`Arg::Fd`] therefore occupies zero payload
//! bytes and only records the slot in the argument list.
//!
//! Every parse path is checked arithmetic: malformed or truncated frames are
//! rejected with [`WireError`] and can never panic.

use std::fmt;

/// Wayland header size in bytes.
pub const HEADER_LEN: usize = 8;
/// Largest representable four-byte-aligned message (`u16` size field).
pub const MAX_MESSAGE_SIZE: usize = 65_532;

/// Opaque placeholder for an out-of-band file descriptor.
pub type FdToken = i32;

/// A 24.8 fixed-point Wayland value.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fixed(pub i32);

impl Fixed {
    /// Zero.
    pub const ZERO: Self = Self(0);

    /// Wrap a raw wire value.
    #[must_use]
    pub const fn from_raw(raw: i32) -> Self {
        Self(raw)
    }

    /// The raw wire value.
    #[must_use]
    pub const fn raw(self) -> i32 {
        self.0
    }

    /// Convert to fixed point, saturating rather than wrapping or panicking.
    #[must_use]
    pub fn from_f64(value: f64) -> Self {
        let scaled = (value * 256.0).round();
        if scaled.is_nan() {
            Self::ZERO
        } else if scaled >= f64::from(i32::MAX) {
            Self(i32::MAX)
        } else if scaled <= f64::from(i32::MIN) {
            Self(i32::MIN)
        } else {
            Self(scaled as i32)
        }
    }

    /// Convert from whole units.
    #[must_use]
    pub const fn from_int(value: i32) -> Self {
        Self(value.saturating_mul(256))
    }

    /// Convert the fractional value to `f64`.
    #[must_use]
    pub fn to_f64(self) -> f64 {
        f64::from(self.0) / 256.0
    }

    /// Truncate toward zero.
    #[must_use]
    pub const fn to_int(self) -> i32 {
        self.0 / 256
    }
}

/// The wire type of one Wayland argument.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ArgType {
    /// Signed 32-bit integer.
    Int,
    /// Unsigned 32-bit integer.
    Uint,
    /// 24.8 signed fixed point.
    Fixed,
    /// NUL-terminated UTF-8, length-prefixed and padded.
    String,
    /// Object id reference (zero means null).
    Object,
    /// Newly allocated object id.
    NewId,
    /// Length-prefixed byte array.
    Array,
    /// Out-of-band file descriptor (zero wire bytes).
    Fd,
}

impl ArgType {
    /// Human-readable name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Int => "int",
            Self::Uint => "uint",
            Self::Fixed => "fixed",
            Self::String => "string",
            Self::Object => "object",
            Self::NewId => "new_id",
            Self::Array => "array",
            Self::Fd => "fd",
        }
    }
}

impl fmt::Display for ArgType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// One decoded Wayland argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Arg {
    /// Signed integer.
    Int(i32),
    /// Unsigned integer.
    Uint(u32),
    /// Fixed point.
    Fixed(Fixed),
    /// UTF-8 string without its NUL terminator.
    String(String),
    /// Object reference.
    Object(u32),
    /// New object id.
    NewId(u32),
    /// Opaque byte array.
    Array(Vec<u8>),
    /// Out-of-band descriptor placeholder.
    Fd(FdToken),
}

impl Arg {
    /// Whether this value can stand in for `expected`.
    #[must_use]
    pub const fn is_type(&self, expected: ArgType) -> bool {
        matches!(
            (self, expected),
            (Self::Int(_), ArgType::Int)
                | (Self::Uint(_), ArgType::Uint)
                | (Self::Fixed(_), ArgType::Fixed)
                | (Self::String(_), ArgType::String)
                | (Self::Object(_), ArgType::Object)
                | (Self::NewId(_), ArgType::NewId)
                | (Self::Array(_), ArgType::Array)
                | (Self::Fd(_), ArgType::Fd)
        )
    }

    /// Read as a `u32` for any four-byte unsigned role.
    #[must_use]
    pub const fn as_u32(&self) -> Option<u32> {
        match self {
            Self::Uint(v) | Self::Object(v) | Self::NewId(v) => Some(*v),
            _ => None,
        }
    }

    /// Read as an `i32`.
    #[must_use]
    pub const fn as_i32(&self) -> Option<i32> {
        match self {
            Self::Int(v) => Some(*v),
            _ => None,
        }
    }

    /// Read as a string.
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(v) => Some(v),
            _ => None,
        }
    }

    /// Read as bytes.
    #[must_use]
    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Array(v) => Some(v),
            _ => None,
        }
    }

    fn encode(&self, out: &mut Vec<u8>) -> Result<(), WireError> {
        match self {
            Self::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
            Self::Uint(v) | Self::Object(v) | Self::NewId(v) => {
                out.extend_from_slice(&v.to_le_bytes());
            }
            Self::Fixed(v) => out.extend_from_slice(&v.0.to_le_bytes()),
            Self::Fd(_) => {}
            Self::String(v) => {
                let len = v.len().checked_add(1).ok_or(WireError::LengthOverflow)?;
                let len = u32::try_from(len).map_err(|_| WireError::LengthOverflow)?;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(v.as_bytes());
                out.push(0);
                push_padding(out, v.len() + 1)?;
            }
            Self::Array(v) => {
                let len = u32::try_from(v.len()).map_err(|_| WireError::LengthOverflow)?;
                out.extend_from_slice(&len.to_le_bytes());
                out.extend_from_slice(v);
                push_padding(out, v.len())?;
            }
        }
        Ok(())
    }
}

fn push_padding(out: &mut Vec<u8>, payload_len: usize) -> Result<(), WireError> {
    let padded = padded_len(payload_len)?;
    out.resize(out.len().checked_add(padded - payload_len).ok_or(WireError::LengthOverflow)?, 0);
    Ok(())
}

fn padded_len(len: usize) -> Result<usize, WireError> {
    let plus = len.checked_add(3).ok_or(WireError::LengthOverflow)?;
    Ok(plus & !3)
}

/// A refused wire frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WireError {
    /// The input ended before the declared frame size.
    Truncated {
        /// Bytes required.
        needed: usize,
        /// Bytes available.
        available: usize,
    },
    /// The size field is impossible (not aligned, too small, or too large).
    InvalidSize {
        /// The offending size.
        size: usize,
    },
    /// An encoded message would exceed the 16-bit size field.
    MessageTooLarge {
        /// The offending size.
        size: usize,
    },
    /// A length computation overflowed `usize`.
    LengthOverflow,
    /// A string was empty, unterminated, or contained an interior NUL.
    InvalidString {
        /// Why it was rejected.
        reason: &'static str,
    },
    /// A string payload was not valid UTF-8.
    InvalidUtf8,
    /// The interface name is not part of the supported core protocol.
    UnknownInterface(String),
    /// The opcode is not defined for the interface.
    UnknownOpcode {
        /// Interface name.
        interface: &'static str,
        /// Opcode.
        opcode: u16,
    },
    /// The argument count does not match the protocol signature.
    ArgumentCount {
        /// Interface name.
        interface: &'static str,
        /// Opcode.
        opcode: u16,
        /// Expected count.
        expected: usize,
        /// Actual count.
        actual: usize,
    },
    /// An argument has the wrong wire type.
    ArgumentType {
        /// Interface name.
        interface: &'static str,
        /// Opcode.
        opcode: u16,
        /// Argument index.
        index: usize,
        /// Expected type.
        expected: ArgType,
    },
    /// Argument payload was not fully consumed.
    TrailingBytes(usize),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated { needed, available } => {
                write!(f, "truncated frame: need {needed} bytes, have {available}")
            }
            Self::InvalidSize { size } => write!(f, "invalid Wayland frame size {size}"),
            Self::MessageTooLarge { size } => write!(f, "message size {size} exceeds 65532"),
            Self::LengthOverflow => f.write_str("length overflow"),
            Self::InvalidString { reason } => write!(f, "invalid Wayland string: {reason}"),
            Self::InvalidUtf8 => f.write_str("string is not valid UTF-8"),
            Self::UnknownInterface(name) => write!(f, "unknown Wayland interface {name:?}"),
            Self::UnknownOpcode { interface, opcode } => {
                write!(f, "{interface} has no opcode {opcode}")
            }
            Self::ArgumentCount { interface, opcode, expected, actual } => {
                write!(f, "{interface} opcode {opcode} expects {expected} args, got {actual}")
            }
            Self::ArgumentType { interface, opcode, index, expected } => {
                write!(f, "{interface} opcode {opcode} arg {index} is not {expected}")
            }
            Self::TrailingBytes(n) => write!(f, "{n} trailing bytes after Wayland arguments"),
        }
    }
}

impl std::error::Error for WireError {}

/// A decoded frame that has not been interpreted against a signature yet.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RawMessage<'a> {
    /// Target object.
    pub object_id: u32,
    /// Request or event opcode.
    pub opcode: u16,
    /// Argument bytes (without the header).
    pub payload: &'a [u8],
}

/// Parse one frame from the front of `input`.
///
/// Returns the frame and the number of bytes consumed. Extra bytes are left
/// for the caller, which allows a stream buffer to decode back-to-back frames.
pub fn parse_frame(input: &[u8]) -> Result<(RawMessage<'_>, usize), WireError> {
    let size = frame_size(input)?
        .ok_or(WireError::Truncated { needed: HEADER_LEN, available: input.len() })?;
    if input.len() < size {
        return Err(WireError::Truncated { needed: size, available: input.len() });
    }
    let object_id = read_u32(input, 0)?;
    let size_opcode = read_u32(input, 4)?;
    Ok((
        RawMessage {
            object_id,
            opcode: (size_opcode & 0xffff) as u16,
            payload: &input[HEADER_LEN..size],
        },
        size,
    ))
}

/// Return the declared size of the frame at the front of `input`.
///
/// `Ok(None)` means fewer than eight header bytes are available. The returned
/// size may exceed `input.len()`; callers read more before calling
/// [`parse_frame`].
pub fn frame_size(input: &[u8]) -> Result<Option<usize>, WireError> {
    if input.len() < HEADER_LEN {
        return Ok(None);
    }
    let size_opcode = read_u32(input, 4)?;
    let size = (size_opcode >> 16) as usize;
    if size < HEADER_LEN || !size.is_multiple_of(4) || size > MAX_MESSAGE_SIZE {
        return Err(WireError::InvalidSize { size });
    }
    Ok(Some(size))
}

fn read_u32(input: &[u8], offset: usize) -> Result<u32, WireError> {
    let end = offset.checked_add(4).ok_or(WireError::LengthOverflow)?;
    let bytes = input
        .get(offset..end)
        .ok_or(WireError::Truncated { needed: end, available: input.len() })?;
    let array: [u8; 4] = bytes
        .try_into()
        .map_err(|_| WireError::Truncated { needed: end, available: input.len() })?;
    Ok(u32::from_le_bytes(array))
}

fn read_i32(input: &[u8], offset: usize) -> Result<i32, WireError> {
    read_u32(input, offset).map(|v| v as i32)
}

/// An encoded Wayland message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    /// Target object id.
    pub object_id: u32,
    /// Request or event opcode.
    pub opcode: u16,
    /// Arguments in protocol order.
    pub args: Vec<Arg>,
}

impl Message {
    /// Encode without a signature check. Prefer [`Self::encode_for`].
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let mut body = Vec::new();
        for arg in &self.args {
            arg.encode(&mut body)?;
        }
        let size = HEADER_LEN.checked_add(body.len()).ok_or(WireError::LengthOverflow)?;
        if size > MAX_MESSAGE_SIZE {
            return Err(WireError::MessageTooLarge { size });
        }
        let size_u16 = u16::try_from(size).map_err(|_| WireError::MessageTooLarge { size })?;
        let size_opcode = (u32::from(size_u16) << 16) | u32::from(self.opcode);
        let mut out = Vec::with_capacity(size);
        out.extend_from_slice(&self.object_id.to_le_bytes());
        out.extend_from_slice(&size_opcode.to_le_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Encode after verifying the argument list against the interface table.
    pub fn encode_for(&self, interface: Interface, opcode: u16) -> Result<Vec<u8>, WireError> {
        let spec = interface
            .request(opcode)
            .ok_or(WireError::UnknownOpcode { interface: interface.name(), opcode })?;
        check_args(interface.name(), opcode, spec.signature, &self.args)?;
        self.encode()
    }
}

fn check_args(
    interface: &'static str,
    opcode: u16,
    signature: &[ArgType],
    args: &[Arg],
) -> Result<(), WireError> {
    if arg_count(signature) != args.len() {
        return Err(WireError::ArgumentCount {
            interface,
            opcode,
            expected: arg_count(signature),
            actual: args.len(),
        });
    }
    for (index, (arg, expected)) in args.iter().zip(signature).enumerate() {
        if !arg.is_type(*expected) {
            return Err(WireError::ArgumentType { interface, opcode, index, expected: *expected });
        }
    }
    Ok(())
}

const fn arg_count(signature: &[ArgType]) -> usize {
    signature.len()
}

/// Decode arguments against an explicit signature.
pub fn decode_args(payload: &[u8], signature: &[ArgType]) -> Result<Vec<Arg>, WireError> {
    let mut cursor = 0usize;
    let mut args = Vec::with_capacity(signature.len());
    for ty in signature {
        let arg = match ty {
            ArgType::Int => {
                let value = read_i32(payload, cursor)?;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                Arg::Int(value)
            }
            ArgType::Uint => {
                let value = read_u32(payload, cursor)?;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                Arg::Uint(value)
            }
            ArgType::Fixed => {
                let value = read_i32(payload, cursor)?;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                Arg::Fixed(Fixed(value))
            }
            ArgType::Object => {
                let value = read_u32(payload, cursor)?;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                Arg::Object(value)
            }
            ArgType::NewId => {
                let value = read_u32(payload, cursor)?;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                Arg::NewId(value)
            }
            ArgType::Fd => Arg::Fd(0),
            ArgType::String => {
                let len = read_u32(payload, cursor)? as usize;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                if len == 0 {
                    return Err(WireError::InvalidString { reason: "zero length" });
                }
                let end = cursor.checked_add(len).ok_or(WireError::LengthOverflow)?;
                let bytes = payload
                    .get(cursor..end)
                    .ok_or(WireError::Truncated { needed: end, available: payload.len() })?;
                if bytes.last().copied() != Some(0) {
                    return Err(WireError::InvalidString { reason: "missing NUL terminator" });
                }
                let text_bytes = &bytes[..bytes.len() - 1];
                if text_bytes.contains(&0) {
                    return Err(WireError::InvalidString { reason: "interior NUL" });
                }
                let text =
                    std::str::from_utf8(text_bytes).map_err(|_| WireError::InvalidUtf8)?.to_owned();
                cursor = cursor.checked_add(padded_len(len)?).ok_or(WireError::LengthOverflow)?;
                Arg::String(text)
            }
            ArgType::Array => {
                let len = read_u32(payload, cursor)? as usize;
                cursor = cursor.checked_add(4).ok_or(WireError::LengthOverflow)?;
                let end = cursor.checked_add(len).ok_or(WireError::LengthOverflow)?;
                let bytes = payload
                    .get(cursor..end)
                    .ok_or(WireError::Truncated { needed: end, available: payload.len() })?;
                let value = bytes.to_vec();
                cursor = cursor.checked_add(padded_len(len)?).ok_or(WireError::LengthOverflow)?;
                Arg::Array(value)
            }
        };
        args.push(arg);
    }
    if cursor != payload.len() {
        return Err(WireError::TrailingBytes(payload.len().saturating_sub(cursor)));
    }
    Ok(args)
}

/// Decode a complete frame and verify its opcode and signature.
pub fn decode_request(
    frame: &[u8],
    interface: Interface,
    opcode: u16,
) -> Result<(u32, Vec<Arg>), WireError> {
    let spec = interface
        .request(opcode)
        .ok_or(WireError::UnknownOpcode { interface: interface.name(), opcode })?;
    let (raw, _) = parse_frame(frame)?;
    if raw.opcode != opcode {
        return Err(WireError::UnknownOpcode { interface: interface.name(), opcode: raw.opcode });
    }
    let args = decode_args(raw.payload, spec.signature)?;
    Ok((raw.object_id, args))
}

/// Encode a client request after checking its signature.
pub fn encode_request(
    object_id: u32,
    interface: Interface,
    opcode: u16,
    args: &[Arg],
) -> Result<Vec<u8>, WireError> {
    Message { object_id, opcode, args: args.to_vec() }.encode_for(interface, opcode)
}

/// One request signature.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RequestSpec {
    /// Protocol name.
    pub name: &'static str,
    /// Argument types.
    pub signature: &'static [ArgType],
}

/// One event signature.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EventSpec {
    /// Protocol name.
    pub name: &'static str,
    /// Argument types.
    pub signature: &'static [ArgType],
}

const I: ArgType = ArgType::Int;
const U: ArgType = ArgType::Uint;
const F: ArgType = ArgType::Fixed;
const S: ArgType = ArgType::String;
const O: ArgType = ArgType::Object;
const N: ArgType = ArgType::NewId;
const A: ArgType = ArgType::Array;
const H: ArgType = ArgType::Fd;

macro_rules! request {
    ($name:literal, [$($ty:expr),*]) => {
        RequestSpec { name: $name, signature: &[$($ty),*] }
    };
}

macro_rules! event {
    ($name:literal, [$($ty:expr),*]) => {
        EventSpec { name: $name, signature: &[$($ty),*] }
    };
}

static DISPLAY_REQUESTS: &[RequestSpec] = &[request!("sync", [N]), request!("get_registry", [N])];
static DISPLAY_EVENTS: &[EventSpec] = &[event!("error", [O, U, S]), event!("delete_id", [U])];

static REGISTRY_REQUESTS: &[RequestSpec] = &[request!("bind", [U, S, U, N])];
static REGISTRY_EVENTS: &[EventSpec] = &[event!("global", [U, S, U]), event!("global_remove", [U])];

static COMPOSITOR_REQUESTS: &[RequestSpec] =
    &[request!("create_surface", [N]), request!("create_region", [N])];
static COMPOSITOR_EVENTS: &[EventSpec] = &[];

static REGION_REQUESTS: &[RequestSpec] =
    &[request!("destroy", []), request!("add", [I, I, I, I]), request!("subtract", [I, I, I, I])];
static REGION_EVENTS: &[EventSpec] = &[];

static SURFACE_REQUESTS: &[RequestSpec] = &[
    request!("destroy", []),
    request!("attach", [O, I, I]),
    request!("damage", [I, I, I, I]),
    request!("frame", [N]),
    request!("set_opaque_region", [O]),
    request!("set_input_region", [O]),
    request!("commit", []),
    request!("set_buffer_transform", [I]),
    request!("set_buffer_scale", [I]),
    request!("damage_buffer", [I, I, I, I]),
    request!("offset", [I, I]),
];
static SURFACE_EVENTS: &[EventSpec] = &[
    event!("enter", [O]),
    event!("leave", [O]),
    event!("preferred_buffer_scale", [I]),
    event!("preferred_buffer_transform", [U]),
];

static SHM_REQUESTS: &[RequestSpec] = &[request!("create_pool", [N, H, I])];
static SHM_EVENTS: &[EventSpec] = &[event!("format", [U])];

static SHM_POOL_REQUESTS: &[RequestSpec] = &[
    request!("create_buffer", [N, I, I, I, I, U]),
    request!("destroy", []),
    request!("resize", [I]),
];
static SHM_POOL_EVENTS: &[EventSpec] = &[];

static BUFFER_REQUESTS: &[RequestSpec] = &[request!("destroy", [])];
static BUFFER_EVENTS: &[EventSpec] = &[event!("release", [])];

static CALLBACK_REQUESTS: &[RequestSpec] = &[];
static CALLBACK_EVENTS: &[EventSpec] = &[event!("done", [U])];

static WM_BASE_REQUESTS: &[RequestSpec] = &[
    request!("destroy", []),
    request!("create_positioner", [N]),
    request!("get_xdg_surface", [N, O]),
    request!("pong", [U]),
];
static WM_BASE_EVENTS: &[EventSpec] = &[event!("ping", [U])];

static POSITIONER_REQUESTS: &[RequestSpec] = &[
    request!("destroy", []),
    request!("set_size", [I, I]),
    request!("set_anchor_rect", [I, I, I, I]),
    request!("set_anchor", [U]),
    request!("set_gravity", [U]),
    request!("set_constraint_adjustment", [U]),
    request!("set_offset", [I, I]),
    request!("set_reactive", []),
    request!("set_parent_size", [I, I]),
    request!("set_parent_configure", [U]),
];
static POSITIONER_EVENTS: &[EventSpec] = &[];

static XDG_SURFACE_REQUESTS: &[RequestSpec] = &[
    request!("destroy", []),
    request!("get_toplevel", [N]),
    request!("get_popup", [N, O, O]),
    request!("set_window_geometry", [I, I, I, I]),
    request!("ack_configure", [U]),
];
static XDG_SURFACE_EVENTS: &[EventSpec] = &[event!("configure", [U])];

static TOPLEVEL_REQUESTS: &[RequestSpec] = &[
    request!("destroy", []),
    request!("set_parent", [O]),
    request!("set_title", [S]),
    request!("set_app_id", [S]),
    request!("show_window_menu", [O, U, I, I]),
    request!("move", [O, U]),
    request!("resize", [O, U, U]),
    request!("set_max_size", [I, I]),
    request!("set_min_size", [I, I]),
    request!("set_maximized", []),
    request!("unset_maximized", []),
    request!("set_fullscreen", [O]),
    request!("unset_fullscreen", []),
    request!("set_minimized", []),
];
static TOPLEVEL_EVENTS: &[EventSpec] = &[
    event!("configure", [I, I, A]),
    event!("close", []),
    event!("configure_bounds", [I, I]),
    event!("wm_capabilities", [A]),
];

static SEAT_REQUESTS: &[RequestSpec] = &[
    request!("get_pointer", [N]),
    request!("get_keyboard", [N]),
    request!("get_touch", [N]),
    request!("release", []),
];
static SEAT_EVENTS: &[EventSpec] = &[event!("capabilities", [U]), event!("name", [S])];

static POINTER_REQUESTS: &[RequestSpec] =
    &[request!("set_cursor", [U, O, I, I]), request!("release", [])];
static POINTER_EVENTS: &[EventSpec] = &[
    event!("enter", [U, O, F, F]),
    event!("leave", [U, O]),
    event!("motion", [U, F, F]),
    event!("button", [U, U, U, U]),
    event!("axis", [U, U, F]),
    event!("frame", []),
    event!("axis_source", [U]),
    event!("axis_stop", [U, U]),
    event!("axis_discrete", [U, I]),
    event!("axis_value120", [U, I]),
    event!("axis_relative_direction", [U, U]),
];

static KEYBOARD_REQUESTS: &[RequestSpec] = &[request!("release", [])];
static KEYBOARD_EVENTS: &[EventSpec] = &[
    event!("keymap", [U, H, U]),
    event!("enter", [U, O, A]),
    event!("leave", [U, O]),
    event!("key", [U, U, U, U]),
    event!("modifiers", [U, U, U, U, U]),
    event!("repeat_info", [I, I]),
];

static DEVICE_MANAGER_REQUESTS: &[RequestSpec] =
    &[request!("create_data_source", [N]), request!("get_data_device", [N, O])];
static DEVICE_MANAGER_EVENTS: &[EventSpec] = &[];

static DATA_DEVICE_REQUESTS: &[RequestSpec] = &[
    request!("start_drag", [O, O, O, U]),
    request!("set_selection", [O, U]),
    request!("release", []),
];
static DATA_DEVICE_EVENTS: &[EventSpec] = &[
    event!("data_offer", [N]),
    event!("enter", [U, O, F, F, O]),
    event!("leave", []),
    event!("motion", [U, F, F]),
    event!("drop", []),
    event!("selection", [O]),
];

static DATA_SOURCE_REQUESTS: &[RequestSpec] =
    &[request!("offer", [S]), request!("destroy", []), request!("set_actions", [U])];
static DATA_SOURCE_EVENTS: &[EventSpec] = &[
    event!("target", [S]),
    event!("send", [S, H]),
    event!("cancelled", []),
    event!("dnd_drop_performed", []),
    event!("dnd_finished", []),
    event!("action", [U]),
];

static DATA_OFFER_REQUESTS: &[RequestSpec] = &[
    request!("accept", [U, S]),
    request!("receive", [S, H]),
    request!("destroy", []),
    request!("finish", []),
    request!("set_actions", [U]),
];
static DATA_OFFER_EVENTS: &[EventSpec] =
    &[event!("offer", [S]), event!("source_actions", [U]), event!("action", [U])];

/// A supported core Wayland interface.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Interface {
    /// `wl_display`.
    WlDisplay,
    /// `wl_registry`.
    WlRegistry,
    /// `wl_compositor`.
    WlCompositor,
    /// `wl_region`.
    WlRegion,
    /// `wl_surface`.
    WlSurface,
    /// `wl_shm`.
    WlShm,
    /// `wl_shm_pool`.
    WlShmPool,
    /// `wl_buffer`.
    WlBuffer,
    /// `wl_callback`.
    WlCallback,
    /// `xdg_wm_base`.
    XdgWmBase,
    /// `xdg_positioner`.
    XdgPositioner,
    /// `xdg_surface`.
    XdgSurface,
    /// `xdg_toplevel`.
    XdgToplevel,
    /// `wl_seat`.
    WlSeat,
    /// `wl_pointer`.
    WlPointer,
    /// `wl_keyboard`.
    WlKeyboard,
    /// `wl_data_device_manager`.
    WlDataDeviceManager,
    /// `wl_data_device`.
    WlDataDevice,
    /// `wl_data_source`.
    WlDataSource,
    /// `wl_data_offer`.
    WlDataOffer,
}

impl Interface {
    /// Resolve a registry interface name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "wl_display" => Self::WlDisplay,
            "wl_registry" => Self::WlRegistry,
            "wl_compositor" => Self::WlCompositor,
            "wl_region" => Self::WlRegion,
            "wl_surface" => Self::WlSurface,
            "wl_shm" => Self::WlShm,
            "wl_shm_pool" => Self::WlShmPool,
            "wl_buffer" => Self::WlBuffer,
            "wl_callback" => Self::WlCallback,
            "xdg_wm_base" => Self::XdgWmBase,
            "xdg_positioner" => Self::XdgPositioner,
            "xdg_surface" => Self::XdgSurface,
            "xdg_toplevel" => Self::XdgToplevel,
            "wl_seat" => Self::WlSeat,
            "wl_pointer" => Self::WlPointer,
            "wl_keyboard" => Self::WlKeyboard,
            "wl_data_device_manager" => Self::WlDataDeviceManager,
            "wl_data_device" => Self::WlDataDevice,
            "wl_data_source" => Self::WlDataSource,
            "wl_data_offer" => Self::WlDataOffer,
            _ => return None,
        })
    }

    /// Protocol name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::WlDisplay => "wl_display",
            Self::WlRegistry => "wl_registry",
            Self::WlCompositor => "wl_compositor",
            Self::WlRegion => "wl_region",
            Self::WlSurface => "wl_surface",
            Self::WlShm => "wl_shm",
            Self::WlShmPool => "wl_shm_pool",
            Self::WlBuffer => "wl_buffer",
            Self::WlCallback => "wl_callback",
            Self::XdgWmBase => "xdg_wm_base",
            Self::XdgPositioner => "xdg_positioner",
            Self::XdgSurface => "xdg_surface",
            Self::XdgToplevel => "xdg_toplevel",
            Self::WlSeat => "wl_seat",
            Self::WlPointer => "wl_pointer",
            Self::WlKeyboard => "wl_keyboard",
            Self::WlDataDeviceManager => "wl_data_device_manager",
            Self::WlDataDevice => "wl_data_device",
            Self::WlDataSource => "wl_data_source",
            Self::WlDataOffer => "wl_data_offer",
        }
    }

    /// Request table entry for `opcode`, if defined.
    #[must_use]
    pub fn request(self, opcode: u16) -> Option<&'static RequestSpec> {
        let table = match self {
            Self::WlDisplay => DISPLAY_REQUESTS,
            Self::WlRegistry => REGISTRY_REQUESTS,
            Self::WlCompositor => COMPOSITOR_REQUESTS,
            Self::WlRegion => REGION_REQUESTS,
            Self::WlSurface => SURFACE_REQUESTS,
            Self::WlShm => SHM_REQUESTS,
            Self::WlShmPool => SHM_POOL_REQUESTS,
            Self::WlBuffer => BUFFER_REQUESTS,
            Self::WlCallback => CALLBACK_REQUESTS,
            Self::XdgWmBase => WM_BASE_REQUESTS,
            Self::XdgPositioner => POSITIONER_REQUESTS,
            Self::XdgSurface => XDG_SURFACE_REQUESTS,
            Self::XdgToplevel => TOPLEVEL_REQUESTS,
            Self::WlSeat => SEAT_REQUESTS,
            Self::WlPointer => POINTER_REQUESTS,
            Self::WlKeyboard => KEYBOARD_REQUESTS,
            Self::WlDataDeviceManager => DEVICE_MANAGER_REQUESTS,
            Self::WlDataDevice => DATA_DEVICE_REQUESTS,
            Self::WlDataSource => DATA_SOURCE_REQUESTS,
            Self::WlDataOffer => DATA_OFFER_REQUESTS,
        };
        table.get(opcode as usize)
    }

    /// Event table entry for `opcode`, if defined.
    #[must_use]
    pub fn event(self, opcode: u16) -> Option<&'static EventSpec> {
        let table = match self {
            Self::WlDisplay => DISPLAY_EVENTS,
            Self::WlRegistry => REGISTRY_EVENTS,
            Self::WlCompositor => COMPOSITOR_EVENTS,
            Self::WlRegion => REGION_EVENTS,
            Self::WlSurface => SURFACE_EVENTS,
            Self::WlShm => SHM_EVENTS,
            Self::WlShmPool => SHM_POOL_EVENTS,
            Self::WlBuffer => BUFFER_EVENTS,
            Self::WlCallback => CALLBACK_EVENTS,
            Self::XdgWmBase => WM_BASE_EVENTS,
            Self::XdgPositioner => POSITIONER_EVENTS,
            Self::XdgSurface => XDG_SURFACE_EVENTS,
            Self::XdgToplevel => TOPLEVEL_EVENTS,
            Self::WlSeat => SEAT_EVENTS,
            Self::WlPointer => POINTER_EVENTS,
            Self::WlKeyboard => KEYBOARD_EVENTS,
            Self::WlDataDeviceManager => DEVICE_MANAGER_EVENTS,
            Self::WlDataDevice => DATA_DEVICE_EVENTS,
            Self::WlDataSource => DATA_SOURCE_EVENTS,
            Self::WlDataOffer => DATA_OFFER_EVENTS,
        };
        table.get(opcode as usize)
    }
}

/// `wl_shm` pixel formats.
pub mod shm_format {
    /// 32-bit ARGB with premultiplied alpha (little-endian BGRA bytes).
    pub const ARGB8888: u32 = 0;
    /// 32-bit RGB with an ignored alpha byte.
    pub const XRGB8888: u32 = 1;
}

/// `wl_seat` capability bits.
pub mod seat_capability {
    /// Pointer.
    pub const POINTER: u32 = 1;
    /// Keyboard.
    pub const KEYBOARD: u32 = 2;
    /// Touch (advertised only when a touch device is bridged).
    pub const TOUCH: u32 = 4;
}

/// `wl_pointer.button` states.
pub mod button_state {
    /// Released.
    pub const RELEASED: u32 = 0;
    /// Pressed.
    pub const PRESSED: u32 = 1;
}

/// `wl_keyboard.key` states.
pub mod key_state {
    /// Released.
    pub const RELEASED: u32 = 0;
    /// Pressed.
    pub const PRESSED: u32 = 1;
}

/// `xdg_toplevel` state atoms.
pub mod toplevel_state {
    /// Maximized.
    pub const MAXIMIZED: u32 = 1;
    /// Fullscreen.
    pub const FULLSCREEN: u32 = 2;
    /// Resizing.
    pub const RESIZING: u32 = 3;
    /// Activated (keyboard focus).
    pub const ACTIVATED: u32 = 4;
    /// Tiled to the left edge.
    pub const TILED_LEFT: u32 = 5;
    /// Tiled to the right edge.
    pub const TILED_RIGHT: u32 = 6;
    /// Tiled at the top edge.
    pub const TILED_TOP: u32 = 7;
    /// Tiled at the bottom edge.
    pub const TILED_BOTTOM: u32 = 8;
}

/// `wl_pointer.axis` directions.
pub mod pointer_axis {
    /// Vertical scroll.
    pub const VERTICAL: u32 = 0;
    /// Horizontal scroll.
    pub const HORIZONTAL: u32 = 1;
}

/// `wl_pointer.axis_source` values.
pub mod axis_source {
    /// Scroll wheel.
    pub const WHEEL: u32 = 0;
    /// Finger.
    pub const FINGER: u32 = 1;
    /// Continuous scrolling.
    pub const CONTINUOUS: u32 = 2;
    /// Wheel tilt.
    pub const WHEEL_TILT: u32 = 3;
}

/// `wl_keyboard.keymap` formats.
pub mod keymap_format {
    /// No keymap.
    pub const NO_KEYMAP: u32 = 0;
    /// `xkbcommon` keymap.
    pub const XKB_V1: u32 = 1;
}

/// A server-to-client Wayland event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// `wl_display.error`.
    DisplayError {
        /// Offending object.
        object_id: u32,
        /// Protocol error code.
        code: u32,
        /// Human-readable message.
        message: String,
    },
    /// `wl_display.delete_id`.
    DeleteId {
        /// Server-allocated id to recycle.
        id: u32,
    },
    /// `wl_registry.global`.
    RegistryGlobal {
        /// Registry object.
        registry: u32,
        /// Global name.
        name: u32,
        /// Interface name.
        interface: String,
        /// Advertised version.
        version: u32,
    },
    /// `wl_registry.global_remove`.
    RegistryGlobalRemove {
        /// Registry object.
        registry: u32,
        /// Global name.
        name: u32,
    },
    /// `wl_shm.format`.
    ShmFormat {
        /// `wl_shm` object.
        shm: u32,
        /// Pixel format.
        format: u32,
    },
    /// `wl_buffer.release`.
    BufferRelease {
        /// Buffer object.
        buffer: u32,
    },
    /// `wl_callback.done`.
    CallbackDone {
        /// Callback object.
        callback: u32,
        /// Opaque callback data.
        callback_data: u32,
    },
    /// `xdg_wm_base.ping`.
    WmBasePing {
        /// `xdg_wm_base` object.
        wm_base: u32,
        /// Ping serial.
        serial: u32,
    },
    /// `xdg_surface.configure`.
    XdgSurfaceConfigure {
        /// `xdg_surface` object.
        xdg_surface: u32,
        /// Configure serial.
        serial: u32,
    },
    /// `xdg_toplevel.configure`.
    ToplevelConfigure {
        /// `xdg_toplevel` object.
        toplevel: u32,
        /// Content width.
        width: i32,
        /// Content height.
        height: i32,
        /// State atoms.
        states: Vec<u32>,
    },
    /// `xdg_toplevel.close`.
    ToplevelClose {
        /// `xdg_toplevel` object.
        toplevel: u32,
    },
    /// `xdg_toplevel.configure_bounds`.
    ToplevelConfigureBounds {
        /// `xdg_toplevel` object.
        toplevel: u32,
        /// Maximum width.
        width: i32,
        /// Maximum height.
        height: i32,
    },
    /// `xdg_toplevel.wm_capabilities`.
    ToplevelWmCapabilities {
        /// `xdg_toplevel` object.
        toplevel: u32,
        /// Capability atoms.
        capabilities: Vec<u32>,
    },
    /// `wl_seat.capabilities`.
    SeatCapabilities {
        /// Seat object.
        seat: u32,
        /// Capability bits.
        capabilities: u32,
    },
    /// `wl_seat.name`.
    SeatName {
        /// Seat object.
        seat: u32,
        /// Seat name.
        name: String,
    },
    /// `wl_pointer.enter`.
    PointerEnter {
        /// Pointer object.
        pointer: u32,
        /// Event serial.
        serial: u32,
        /// Entered surface.
        surface: u32,
        /// Surface-local x.
        x: Fixed,
        /// Surface-local y.
        y: Fixed,
    },
    /// `wl_pointer.leave`.
    PointerLeave {
        /// Pointer object.
        pointer: u32,
        /// Event serial.
        serial: u32,
        /// Left surface.
        surface: u32,
    },
    /// `wl_pointer.motion`.
    PointerMotion {
        /// Pointer object.
        pointer: u32,
        /// Milliseconds.
        time: u32,
        /// Surface-local x.
        x: Fixed,
        /// Surface-local y.
        y: Fixed,
    },
    /// `wl_pointer.button`.
    PointerButton {
        /// Pointer object.
        pointer: u32,
        /// Event serial.
        serial: u32,
        /// Milliseconds.
        time: u32,
        /// Linux button code.
        button: u32,
        /// [`button_state`].
        state: u32,
    },
    /// `wl_pointer.axis`.
    PointerAxis {
        /// Pointer object.
        pointer: u32,
        /// Milliseconds.
        time: u32,
        /// [`pointer_axis`].
        axis: u32,
        /// Fixed-point scroll amount.
        value: Fixed,
    },
    /// `wl_pointer.frame`.
    PointerFrame {
        /// Pointer object.
        pointer: u32,
    },
    /// `wl_pointer.axis_source`.
    PointerAxisSource {
        /// Pointer object.
        pointer: u32,
        /// [`axis_source`].
        axis_source: u32,
    },
    /// `wl_keyboard.keymap`.
    KeyboardKeymap {
        /// Keyboard object.
        keyboard: u32,
        /// [`keymap_format`].
        format: u32,
        /// Keymap size.
        size: u32,
    },
    /// `wl_keyboard.enter`.
    KeyboardEnter {
        /// Keyboard object.
        keyboard: u32,
        /// Event serial.
        serial: u32,
        /// Focused surface.
        surface: u32,
        /// Already-pressed evdev codes.
        keys: Vec<u32>,
    },
    /// `wl_keyboard.leave`.
    KeyboardLeave {
        /// Keyboard object.
        keyboard: u32,
        /// Event serial.
        serial: u32,
        /// Surface that lost focus.
        surface: u32,
    },
    /// `wl_keyboard.key`.
    KeyboardKey {
        /// Keyboard object.
        keyboard: u32,
        /// Event serial.
        serial: u32,
        /// Milliseconds.
        time: u32,
        /// Linux evdev code.
        key: u32,
        /// [`key_state`].
        state: u32,
    },
    /// `wl_keyboard.modifiers`.
    KeyboardModifiers {
        /// Keyboard object.
        keyboard: u32,
        /// Event serial.
        serial: u32,
        /// Depressed modifier mask.
        depressed: u32,
        /// Latched modifier mask.
        latched: u32,
        /// Locked modifier mask.
        locked: u32,
        /// Active layout group.
        group: u32,
    },
    /// `wl_keyboard.repeat_info`.
    KeyboardRepeatInfo {
        /// Keyboard object.
        keyboard: u32,
        /// Keys per second.
        rate: i32,
        /// Delay in milliseconds.
        delay: i32,
    },
    /// `wl_data_device.data_offer`.
    DataDeviceDataOffer {
        /// Data device object.
        device: u32,
        /// Newly allocated offer.
        id: u32,
    },
    /// `wl_data_device.selection`.
    DataDeviceSelection {
        /// Data device object.
        device: u32,
        /// Offer, or zero for none.
        id: u32,
    },
    /// `wl_data_offer.offer`.
    DataOfferOffer {
        /// Offer object.
        offer: u32,
        /// Advertised MIME type.
        mime: String,
    },
    /// `wl_data_source.send`.
    DataSourceSend {
        /// Source object.
        source: u32,
        /// Requested MIME type.
        mime: String,
    },
    /// `wl_data_source.cancelled`.
    DataSourceCancelled {
        /// Source object.
        source: u32,
    },
}

impl Event {
    /// Encode this event after checking its protocol signature.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        match self {
            Self::DisplayError { object_id, code, message } => encode_event(
                1,
                Interface::WlDisplay,
                0,
                &[Arg::Object(*object_id), Arg::Uint(*code), Arg::String(message.clone())],
            ),
            Self::DeleteId { id } => encode_event(1, Interface::WlDisplay, 1, &[Arg::Uint(*id)]),
            Self::RegistryGlobal { registry, name, interface, version } => encode_event(
                *registry,
                Interface::WlRegistry,
                0,
                &[Arg::Uint(*name), Arg::String(interface.clone()), Arg::Uint(*version)],
            ),
            Self::RegistryGlobalRemove { registry, name } => {
                encode_event(*registry, Interface::WlRegistry, 1, &[Arg::Uint(*name)])
            }
            Self::ShmFormat { shm, format } => {
                encode_event(*shm, Interface::WlShm, 0, &[Arg::Uint(*format)])
            }
            Self::BufferRelease { buffer } => encode_event(*buffer, Interface::WlBuffer, 0, &[]),
            Self::CallbackDone { callback, callback_data } => {
                encode_event(*callback, Interface::WlCallback, 0, &[Arg::Uint(*callback_data)])
            }
            Self::WmBasePing { wm_base, serial } => {
                encode_event(*wm_base, Interface::XdgWmBase, 0, &[Arg::Uint(*serial)])
            }
            Self::XdgSurfaceConfigure { xdg_surface, serial } => {
                encode_event(*xdg_surface, Interface::XdgSurface, 0, &[Arg::Uint(*serial)])
            }
            Self::ToplevelConfigure { toplevel, width, height, states } => {
                let mut atoms = Vec::with_capacity(states.len() * 4);
                for state in states {
                    atoms.extend_from_slice(&state.to_le_bytes());
                }
                encode_event(
                    *toplevel,
                    Interface::XdgToplevel,
                    0,
                    &[Arg::Int(*width), Arg::Int(*height), Arg::Array(atoms)],
                )
            }
            Self::ToplevelClose { toplevel } => {
                encode_event(*toplevel, Interface::XdgToplevel, 1, &[])
            }
            Self::ToplevelConfigureBounds { toplevel, width, height } => encode_event(
                *toplevel,
                Interface::XdgToplevel,
                2,
                &[Arg::Int(*width), Arg::Int(*height)],
            ),
            Self::ToplevelWmCapabilities { toplevel, capabilities } => {
                let mut atoms = Vec::with_capacity(capabilities.len() * 4);
                for capability in capabilities {
                    atoms.extend_from_slice(&capability.to_le_bytes());
                }
                encode_event(*toplevel, Interface::XdgToplevel, 3, &[Arg::Array(atoms)])
            }
            Self::SeatCapabilities { seat, capabilities } => {
                encode_event(*seat, Interface::WlSeat, 0, &[Arg::Uint(*capabilities)])
            }
            Self::SeatName { seat, name } => {
                encode_event(*seat, Interface::WlSeat, 1, &[Arg::String(name.clone())])
            }
            Self::PointerEnter { pointer, serial, surface, x, y } => encode_event(
                *pointer,
                Interface::WlPointer,
                0,
                &[Arg::Uint(*serial), Arg::Object(*surface), Arg::Fixed(*x), Arg::Fixed(*y)],
            ),
            Self::PointerLeave { pointer, serial, surface } => encode_event(
                *pointer,
                Interface::WlPointer,
                1,
                &[Arg::Uint(*serial), Arg::Object(*surface)],
            ),
            Self::PointerMotion { pointer, time, x, y } => encode_event(
                *pointer,
                Interface::WlPointer,
                2,
                &[Arg::Uint(*time), Arg::Fixed(*x), Arg::Fixed(*y)],
            ),
            Self::PointerButton { pointer, serial, time, button, state } => encode_event(
                *pointer,
                Interface::WlPointer,
                3,
                &[Arg::Uint(*serial), Arg::Uint(*time), Arg::Uint(*button), Arg::Uint(*state)],
            ),
            Self::PointerAxis { pointer, time, axis, value } => encode_event(
                *pointer,
                Interface::WlPointer,
                4,
                &[Arg::Uint(*time), Arg::Uint(*axis), Arg::Fixed(*value)],
            ),
            Self::PointerFrame { pointer } => encode_event(*pointer, Interface::WlPointer, 5, &[]),
            Self::PointerAxisSource { pointer, axis_source } => {
                encode_event(*pointer, Interface::WlPointer, 6, &[Arg::Uint(*axis_source)])
            }
            Self::KeyboardKeymap { keyboard, format, size } => encode_event(
                *keyboard,
                Interface::WlKeyboard,
                0,
                &[Arg::Uint(*format), Arg::Fd(0), Arg::Uint(*size)],
            ),
            Self::KeyboardEnter { keyboard, serial, surface, keys } => {
                let mut codes = Vec::with_capacity(keys.len() * 4);
                for key in keys {
                    codes.extend_from_slice(&key.to_le_bytes());
                }
                encode_event(
                    *keyboard,
                    Interface::WlKeyboard,
                    1,
                    &[Arg::Uint(*serial), Arg::Object(*surface), Arg::Array(codes)],
                )
            }
            Self::KeyboardLeave { keyboard, serial, surface } => encode_event(
                *keyboard,
                Interface::WlKeyboard,
                2,
                &[Arg::Uint(*serial), Arg::Object(*surface)],
            ),
            Self::KeyboardKey { keyboard, serial, time, key, state } => encode_event(
                *keyboard,
                Interface::WlKeyboard,
                3,
                &[Arg::Uint(*serial), Arg::Uint(*time), Arg::Uint(*key), Arg::Uint(*state)],
            ),
            Self::KeyboardModifiers { keyboard, serial, depressed, latched, locked, group } => {
                encode_event(
                    *keyboard,
                    Interface::WlKeyboard,
                    4,
                    &[
                        Arg::Uint(*serial),
                        Arg::Uint(*depressed),
                        Arg::Uint(*latched),
                        Arg::Uint(*locked),
                        Arg::Uint(*group),
                    ],
                )
            }
            Self::KeyboardRepeatInfo { keyboard, rate, delay } => encode_event(
                *keyboard,
                Interface::WlKeyboard,
                5,
                &[Arg::Int(*rate), Arg::Int(*delay)],
            ),
            Self::DataDeviceDataOffer { device, id } => {
                encode_event(*device, Interface::WlDataDevice, 0, &[Arg::NewId(*id)])
            }
            Self::DataDeviceSelection { device, id } => {
                encode_event(*device, Interface::WlDataDevice, 5, &[Arg::Object(*id)])
            }
            Self::DataOfferOffer { offer, mime } => {
                encode_event(*offer, Interface::WlDataOffer, 0, &[Arg::String(mime.clone())])
            }
            Self::DataSourceSend { source, mime } => encode_event(
                *source,
                Interface::WlDataSource,
                1,
                &[Arg::String(mime.clone()), Arg::Fd(0)],
            ),
            Self::DataSourceCancelled { source } => {
                encode_event(*source, Interface::WlDataSource, 2, &[])
            }
        }
    }
}

fn encode_event(
    object_id: u32,
    interface: Interface,
    opcode: u16,
    args: &[Arg],
) -> Result<Vec<u8>, WireError> {
    let spec = interface
        .event(opcode)
        .ok_or(WireError::UnknownOpcode { interface: interface.name(), opcode })?;
    check_args(interface.name(), opcode, spec.signature, args)?;
    Message { object_id, opcode, args: args.to_vec() }.encode()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_point_clamps_without_panicking() {
        assert_eq!(Fixed::from_f64(f64::NAN), Fixed::ZERO);
        assert_eq!(Fixed::from_f64(f64::INFINITY), Fixed(i32::MAX));
        assert_eq!(Fixed::from_f64(f64::NEG_INFINITY), Fixed(i32::MIN));
        assert_eq!(Fixed::from_int(i32::MAX), Fixed(i32::MAX));
        assert_eq!(Fixed::from_int(1).to_int(), 1);
    }

    #[test]
    fn every_signature_encodes_and_decodes() {
        for interface in [
            Interface::WlDisplay,
            Interface::WlRegistry,
            Interface::WlCompositor,
            Interface::WlRegion,
            Interface::WlSurface,
            Interface::WlShm,
            Interface::WlShmPool,
            Interface::WlBuffer,
            Interface::XdgWmBase,
            Interface::XdgPositioner,
            Interface::XdgSurface,
            Interface::XdgToplevel,
            Interface::WlSeat,
            Interface::WlPointer,
            Interface::WlKeyboard,
            Interface::WlDataDeviceManager,
            Interface::WlDataDevice,
            Interface::WlDataSource,
            Interface::WlDataOffer,
        ] {
            let mut opcode = 0u16;
            while let Some(spec) = interface.request(opcode) {
                let args: Vec<Arg> = spec
                    .signature
                    .iter()
                    .map(|ty| match ty {
                        ArgType::Int => Arg::Int(-7),
                        ArgType::Uint => Arg::Uint(7),
                        ArgType::Fixed => Arg::Fixed(Fixed::from_f64(1.5)),
                        ArgType::String => Arg::String(String::from("x")),
                        ArgType::Object => Arg::Object(9),
                        ArgType::NewId => Arg::NewId(10),
                        ArgType::Array => Arg::Array(vec![1, 2, 3]),
                        ArgType::Fd => Arg::Fd(0),
                    })
                    .collect();
                let frame = encode_request(5, interface, opcode, &args).unwrap();
                let (object, decoded) = decode_request(&frame, interface, opcode).unwrap();
                assert_eq!(object, 5);
                assert_eq!(decoded, args);
                opcode += 1;
            }
        }
    }
}
