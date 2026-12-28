//! Safe-Rust Go-gob transport for the pinned RON protocol.
//!
//! Encoder: emits the exact pin-derived type definition blob (IDs 64..76)
//! before the first value message, then type ID 64 + value for each
//! `ron.Message`; map keys are emitted in deterministic sorted order.
//!
//! Decoder: parses arbitrary remote type descriptors (Go type IDs are
//! assigned per server process), validates them, and decodes values by
//! field name into [`crate::ron`] structs.  Every length is bounds-checked
//! against the enclosing message and the configured message-size cap;
//! malformed input returns [`GobError`] and never panics.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};

use crate::ron::{Client, Command, ConnTest, File, Filter, Message, Process, RON_MAGIC, Response};

/// The pinned type-definition blob (message frames for IDs 64..76).
pub const TYPE_DEFINITIONS: &[u8] = include_bytes!("../tests/vectors/type-definitions.bin");
/// Default bound on one length-prefixed gob message (16 MiB).
pub const MAX_GOB_MESSAGE_BYTES: usize = 16 * 1024 * 1024;
/// The wire type ID of `ron.Message` in the pinned type definitions.
pub const MESSAGE_TYPE_ID: i64 = 64;
const MAX_NESTING: usize = 64;
const MAX_TYPE_DEFINITIONS: usize = 4096;
const MAX_TYPE_BYTES: usize = 4 * 1024 * 1024;
const MAX_STRUCT_FIELDS: usize = 1024;
const MAX_COLLECTION_ITEMS: usize = 65536;

#[derive(Debug)]
pub enum GobError {
    Eof,
    UnexpectedEof,
    Io(io::Error),
    BadUint,
    MessageTooLarge(u64),
    Malformed(String),
    DuplicateType(i64),
    UnknownType(i64),
    InvalidTypeId(i64),
    UnsupportedType(String),
    TrailingBytes,
    TypeMismatch(String),
    InvalidUtf8,
    EncodeTooLarge(usize),
}

impl fmt::Display for GobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GobError::Eof => f.write_str("gob: end of stream"),
            GobError::UnexpectedEof => f.write_str("gob: unexpected end of stream"),
            GobError::Io(e) => write!(f, "gob: {e}"),
            GobError::BadUint => f.write_str("gob: invalid encoded unsigned integer"),
            GobError::MessageTooLarge(n) => write!(f, "gob: message length {n} exceeds cap"),
            GobError::Malformed(m) => write!(f, "gob: malformed input: {m}"),
            GobError::DuplicateType(id) => write!(f, "gob: duplicate type id {id}"),
            GobError::UnknownType(id) => write!(f, "gob: unknown type id {id}"),
            GobError::InvalidTypeId(id) => write!(f, "gob: invalid type id {id}"),
            GobError::UnsupportedType(m) => write!(f, "gob: unsupported type: {m}"),
            GobError::TrailingBytes => f.write_str("gob: trailing bytes in message"),
            GobError::TypeMismatch(m) => write!(f, "gob: type mismatch: {m}"),
            GobError::InvalidUtf8 => f.write_str("gob: string value is not UTF-8"),
            GobError::EncodeTooLarge(n) => write!(f, "gob: encoded message {n} exceeds cap"),
        }
    }
}

impl std::error::Error for GobError {}

impl From<io::Error> for GobError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            GobError::UnexpectedEof
        } else {
            GobError::Io(e)
        }
    }
}

fn malformed(message: impl Into<String>) -> GobError {
    GobError::Malformed(message.into())
}

fn type_mismatch(message: impl Into<String>) -> GobError {
    GobError::TypeMismatch(message.into())
}

// ---------------------------------------------------------------------------
// RON magic handshake
// ---------------------------------------------------------------------------

/// Write the exact three-byte RON handshake `"RON"`.
pub fn write_ron_magic<W: Write>(writer: &mut W) -> io::Result<()> {
    writer.write_all(RON_MAGIC)?;
    writer.flush()
}

/// Read exactly three bytes and require `"RON"`.
pub fn read_ron_magic<R: Read>(reader: &mut R) -> io::Result<()> {
    let mut magic = [0u8; 3];
    reader.read_exact(&mut magic)?;
    if &magic != RON_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid RON handshake magic"));
    }
    Ok(())
}

/// Exchange the RON greeting: write `"RON"` first, then require `"RON"`.
pub fn exchange_ron_magic<R: Read, W: Write>(reader: &mut R, writer: &mut W) -> io::Result<()> {
    write_ron_magic(writer)?;
    read_ron_magic(reader)
}

// ---------------------------------------------------------------------------
// Primitive gob encoding
// ---------------------------------------------------------------------------

fn put_uint(out: &mut Vec<u8>, x: u64) {
    if x <= 0x7f {
        out.push(x as u8);
        return;
    }
    let bits = 64 - x.leading_zeros();
    let width = ((bits + 7) / 8) as u8;
    out.push(0u8.wrapping_sub(width));
    for shift in (0..width).rev() {
        out.push((x >> (shift * 8)) as u8);
    }
}

fn put_int(out: &mut Vec<u8>, i: i64) {
    let x = if i < 0 { ((!i as u64) << 1) | 1 } else { (i as u64) << 1 };
    put_uint(out, x);
}

fn put_str(out: &mut Vec<u8>, s: &str) {
    put_uint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    put_uint(out, bytes.len() as u64);
    out.extend_from_slice(bytes);
}

fn put_slice_of_str(out: &mut Vec<u8>, values: &[String]) {
    put_uint(out, values.len() as u64);
    for value in values {
        put_str(out, value);
    }
}

fn put_string_map(out: &mut Vec<u8>, map: &BTreeMap<String, String>) {
    put_uint(out, map.len() as u64);
    for (key, value) in map {
        put_str(out, key);
        put_str(out, value);
    }
}

fn put_commands_map(out: &mut Vec<u8>, map: &BTreeMap<i64, Command>) {
    put_uint(out, map.len() as u64);
    for (key, value) in map {
        put_int(out, *key);
        encode_command(out, value);
    }
}

fn put_processes_map(out: &mut Vec<u8>, map: &BTreeMap<i64, Process>) {
    put_uint(out, map.len() as u64);
    for (key, value) in map {
        put_int(out, *key);
        encode_process(out, value);
    }
}

// ---------------------------------------------------------------------------
// Message value encoding (pinned field numbering)
// ---------------------------------------------------------------------------

struct FieldWriter {
    field: i64,
}

impl FieldWriter {
    fn new() -> Self {
        Self { field: -1 }
    }

    fn field(&mut self, out: &mut Vec<u8>, index: i64) {
        put_uint(out, (index - self.field) as u64);
        self.field = index;
    }

    fn finish(self, out: &mut Vec<u8>) {
        out.push(0);
    }
}

fn encode_message_value(out: &mut Vec<u8>, msg: &Message) {
    let mut w = FieldWriter::new();
    if msg.msg_type != 0 {
        w.field(out, 0);
        put_int(out, msg.msg_type);
    }
    if !msg.uuid.is_empty() {
        w.field(out, 1);
        put_str(out, &msg.uuid);
    }
    if !msg.error.is_empty() {
        w.field(out, 2);
        put_str(out, &msg.error);
    }
    if !msg.commands.is_empty() {
        w.field(out, 3);
        put_commands_map(out, &msg.commands);
    }
    if let Some(client) = &msg.client {
        w.field(out, 4);
        encode_client(out, client);
    }
    if let Some(file) = &msg.file {
        w.field(out, 5);
        encode_file(out, file);
    }
    if !msg.tunnel.is_empty() {
        w.field(out, 6);
        put_bytes(out, &msg.tunnel);
    }
    if !msg.pipe.is_empty() {
        w.field(out, 7);
        put_str(out, &msg.pipe);
    }
    if msg.pipe_mode != 0 {
        w.field(out, 8);
        put_int(out, msg.pipe_mode);
    }
    if !msg.pipe_data.is_empty() {
        w.field(out, 9);
        put_str(out, &msg.pipe_data);
    }
    if msg.ufs_mode != 0 {
        w.field(out, 10);
        put_int(out, msg.ufs_mode);
    }
    if !msg.version.is_empty() {
        w.field(out, 11);
        put_str(out, &msg.version);
    }
    w.finish(out);
}

fn encode_command(out: &mut Vec<u8>, cmd: &Command) {
    let mut w = FieldWriter::new();
    if cmd.id != 0 {
        w.field(out, 0);
        put_int(out, cmd.id);
    }
    if cmd.serial != 0 {
        w.field(out, 1);
        put_uint(out, cmd.serial);
    }
    if cmd.background {
        w.field(out, 2);
        put_uint(out, 1);
    }
    if !cmd.command.is_empty() {
        w.field(out, 3);
        put_slice_of_str(out, &cmd.command);
    }
    if !cmd.files_send.is_empty() {
        w.field(out, 4);
        put_slice_of_str(out, &cmd.files_send);
    }
    if !cmd.files_recv.is_empty() {
        w.field(out, 5);
        put_slice_of_str(out, &cmd.files_recv);
    }
    if let Some(test) = &cmd.conn_test {
        w.field(out, 6);
        encode_conn_test(out, test);
    }
    if cmd.pid != 0 {
        w.field(out, 7);
        put_int(out, cmd.pid);
    }
    if !cmd.kill_all.is_empty() {
        w.field(out, 8);
        put_str(out, &cmd.kill_all);
    }
    if let Some(level) = cmd.level {
        w.field(out, 9);
        put_int(out, level);
    }
    if let Some(filter) = &cmd.filter {
        w.field(out, 10);
        encode_filter(out, filter);
    }
    if !cmd.checked_in.is_empty() {
        w.field(out, 11);
        put_slice_of_str(out, &cmd.checked_in);
    }
    if cmd.issued != 0 {
        w.field(out, 12);
        put_int(out, cmd.issued);
    }
    if !cmd.prefix.is_empty() {
        w.field(out, 13);
        put_str(out, &cmd.prefix);
    }
    if cmd.once {
        w.field(out, 14);
        put_uint(out, 1);
    }
    if !cmd.stdin.is_empty() {
        w.field(out, 15);
        put_str(out, &cmd.stdin);
    }
    if !cmd.stdout.is_empty() {
        w.field(out, 16);
        put_str(out, &cmd.stdout);
    }
    if !cmd.stderr.is_empty() {
        w.field(out, 17);
        put_str(out, &cmd.stderr);
    }
    if !cmd.session.is_empty() {
        w.field(out, 18);
        put_str(out, &cmd.session);
    }
    if cmd.timeout != 0 {
        w.field(out, 19);
        put_int(out, cmd.timeout);
    }
    w.finish(out);
}

fn encode_conn_test(out: &mut Vec<u8>, test: &ConnTest) {
    let mut w = FieldWriter::new();
    if !test.endpoint.is_empty() {
        w.field(out, 0);
        put_str(out, &test.endpoint);
    }
    if test.wait != 0 {
        w.field(out, 1);
        put_int(out, test.wait);
    }
    if !test.packet.is_empty() {
        w.field(out, 2);
        put_bytes(out, &test.packet);
    }
    w.finish(out);
}

fn encode_filter(out: &mut Vec<u8>, filter: &Filter) {
    let mut w = FieldWriter::new();
    if !filter.uuid.is_empty() {
        w.field(out, 0);
        put_str(out, &filter.uuid);
    }
    if !filter.hostname.is_empty() {
        w.field(out, 1);
        put_str(out, &filter.hostname);
    }
    if !filter.arch.is_empty() {
        w.field(out, 2);
        put_str(out, &filter.arch);
    }
    if !filter.os.is_empty() {
        w.field(out, 3);
        put_str(out, &filter.os);
    }
    if !filter.mac.is_empty() {
        w.field(out, 4);
        put_str(out, &filter.mac);
    }
    if !filter.ip.is_empty() {
        w.field(out, 5);
        put_str(out, &filter.ip);
    }
    if !filter.tags.is_empty() {
        w.field(out, 6);
        put_string_map(out, &filter.tags);
    }
    w.finish(out);
}

fn encode_client(out: &mut Vec<u8>, client: &Client) {
    let mut w = FieldWriter::new();
    if !client.uuid.is_empty() {
        w.field(out, 0);
        put_str(out, &client.uuid);
    }
    if !client.arch.is_empty() {
        w.field(out, 1);
        put_str(out, &client.arch);
    }
    if !client.os.is_empty() {
        w.field(out, 2);
        put_str(out, &client.os);
    }
    if !client.version.is_empty() {
        w.field(out, 3);
        put_str(out, &client.version);
    }
    if !client.hostname.is_empty() {
        w.field(out, 4);
        put_str(out, &client.hostname);
    }
    if !client.ips.is_empty() {
        w.field(out, 5);
        put_slice_of_str(out, &client.ips);
    }
    if !client.macs.is_empty() {
        w.field(out, 6);
        put_slice_of_str(out, &client.macs);
    }
    if !client.capabilities.is_empty() {
        w.field(out, 7);
        put_slice_of_str(out, &client.capabilities);
    }
    if !client.sha256.is_empty() {
        w.field(out, 8);
        put_str(out, &client.sha256);
    }
    w.field(out, 9);
    put_processes_map(out, &client.processes);
    w.field(out, 10);
    put_string_map(out, &client.tags);
    if !client.responses.is_empty() {
        w.field(out, 11);
        put_uint(out, client.responses.len() as u64);
        for response in &client.responses {
            encode_response(out, response);
        }
    }
    if client.last_command_id != 0 {
        w.field(out, 12);
        put_int(out, client.last_command_id);
    }
    w.finish(out);
}

fn encode_process(out: &mut Vec<u8>, process: &Process) {
    let mut w = FieldWriter::new();
    if process.pid != 0 {
        w.field(out, 0);
        put_int(out, process.pid);
    }
    if !process.command.is_empty() {
        w.field(out, 1);
        put_slice_of_str(out, &process.command);
    }
    w.finish(out);
}

fn encode_response(out: &mut Vec<u8>, response: &Response) {
    let mut w = FieldWriter::new();
    if response.id != 0 {
        w.field(out, 0);
        put_int(out, response.id);
    }
    if !response.stdout.is_empty() {
        w.field(out, 1);
        put_bytes(out, &response.stdout);
    }
    if !response.stderr.is_empty() {
        w.field(out, 2);
        put_bytes(out, &response.stderr);
    }
    if response.exit_code != 0 {
        w.field(out, 3);
        put_int(out, response.exit_code);
    }
    if response.record_exit_code {
        w.field(out, 4);
        put_uint(out, 1);
    }
    w.finish(out);
}

fn encode_file(out: &mut Vec<u8>, file: &File) {
    let mut w = FieldWriter::new();
    if file.id != 0 {
        w.field(out, 0);
        put_int(out, file.id);
    }
    if !file.name.is_empty() {
        w.field(out, 1);
        put_str(out, &file.name);
    }
    if file.perm != 0 {
        w.field(out, 2);
        put_uint(out, file.perm as u64);
    }
    if file.update {
        w.field(out, 3);
        put_uint(out, 1);
    }
    if let Some(data) = &file.data {
        w.field(out, 4);
        put_bytes(out, data);
    }
    if file.offset != 0 {
        w.field(out, 5);
        put_int(out, file.offset);
    }
    if file.eof {
        w.field(out, 6);
        put_uint(out, 1);
    }
    if file.size != 0 {
        w.field(out, 7);
        put_int(out, file.size);
    }
    if !file.hash.is_empty() {
        w.field(out, 8);
        put_str(out, &file.hash);
    }
    if file.unchanged {
        w.field(out, 9);
        put_uint(out, 1);
    }
    w.finish(out);
}

// ---------------------------------------------------------------------------
// Stream encoder
// ---------------------------------------------------------------------------

/// Gob stream encoder for `ron.Message`.
pub struct GobEncoder<W: Write> {
    writer: W,
    sent_types: bool,
    max_message_size: usize,
}

impl<W: Write> GobEncoder<W> {
    pub fn new(writer: W) -> Self {
        Self { writer, sent_types: false, max_message_size: MAX_GOB_MESSAGE_BYTES }
    }

    pub fn with_max_message_size(mut self, max: usize) -> Self {
        self.max_message_size = max;
        self
    }

    pub fn get_ref(&self) -> &W {
        &self.writer
    }

    pub fn get_mut(&mut self) -> &mut W {
        &mut self.writer
    }

    pub fn into_inner(self) -> W {
        self.writer
    }

    pub fn types_sent(&self) -> bool {
        self.sent_types
    }

    /// Encode one `ron.Message`; the first call emits the pinned type
    /// definitions before the value message, later calls emit only the
    /// value frame.
    pub fn encode_message(&mut self, msg: &Message) -> Result<(), GobError> {
        let mut payload = Vec::new();
        put_int(&mut payload, MESSAGE_TYPE_ID);
        encode_message_value(&mut payload, msg);
        if payload.len() > self.max_message_size {
            return Err(GobError::EncodeTooLarge(payload.len()));
        }
        let mut frame = Vec::with_capacity(payload.len() + 9);
        put_uint(&mut frame, payload.len() as u64);
        frame.extend_from_slice(&payload);
        if !self.sent_types {
            self.writer.write_all(TYPE_DEFINITIONS)?;
            self.sent_types = true;
        }
        self.writer.write_all(&frame)?;
        self.writer.flush()?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Cursor and gob decoding
// ---------------------------------------------------------------------------

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    fn peek_byte(&self) -> Result<u8, GobError> {
        self.data.get(self.pos).copied().ok_or(GobError::UnexpectedEof)
    }

    fn read_byte(&mut self) -> Result<u8, GobError> {
        let byte = self.peek_byte()?;
        self.pos += 1;
        Ok(byte)
    }

    fn read_exact(&mut self, len: usize) -> Result<&'a [u8], GobError> {
        let end = self.pos.checked_add(len).ok_or_else(|| malformed("length overflow"))?;
        let slice =
            self.data.get(self.pos..end).ok_or_else(|| malformed("truncated field data"))?;
        self.pos = end;
        Ok(slice)
    }

    fn read_uint(&mut self) -> Result<u64, GobError> {
        let first = self.read_byte()?;
        if first <= 0x7f {
            return Ok(first as u64);
        }
        let width = (0u8.wrapping_sub(first)) as i32;
        if !(1..=8).contains(&width) {
            return Err(GobError::BadUint);
        }
        let bytes = self.read_exact(width as usize)?;
        let mut x = 0u64;
        for &b in bytes {
            x = (x << 8) | b as u64;
        }
        Ok(x)
    }

    fn read_int(&mut self) -> Result<i64, GobError> {
        let x = self.read_uint()?;
        let i = (x >> 1) as i64;
        Ok(if x & 1 != 0 { !i } else { i })
    }

    fn read_len_prefixed(&mut self) -> Result<&'a [u8], GobError> {
        let len_u = self.read_uint()?;
        let len = usize::try_from(len_u).map_err(|_| malformed("length out of range"))?;
        if len > self.remaining() {
            return Err(malformed("length exceeds input"));
        }
        self.read_exact(len)
    }
}

// ---------------------------------------------------------------------------
// Type descriptors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct FieldDef {
    name: String,
    id: i64,
}

#[derive(Clone, Debug)]
enum TypeDef {
    Struct { name: String, fields: Vec<FieldDef> },
    Slice { name: String, elem: i64 },
    Map { name: String, key: i64, elem: i64 },
}

impl TypeDef {
    fn name(&self) -> &str {
        match self {
            TypeDef::Struct { name, .. }
            | TypeDef::Slice { name, .. }
            | TypeDef::Map { name, .. } => name,
        }
    }
}

fn parse_common_type(c: &mut Cursor<'_>) -> Result<(String, i64), GobError> {
    let mut name: Option<String> = None;
    let mut id: Option<i64> = None;
    let mut prev: i64 = -1;
    loop {
        if c.is_empty() {
            return Err(GobError::UnexpectedEof);
        }
        let delta = c.read_uint()?;
        if delta == 0 {
            break;
        }
        let delta = i64::try_from(delta).map_err(|_| malformed("field delta overflow"))?;
        let field = prev.checked_add(delta).ok_or_else(|| malformed("field index overflow"))?;
        prev = field;
        match field {
            0 => {
                let bytes = c.read_len_prefixed()?;
                let text = std::str::from_utf8(bytes).map_err(|_| GobError::InvalidUtf8)?;
                name = Some(text.to_owned());
            }
            1 => id = Some(c.read_int()?),
            _ => return Err(malformed("CommonType field out of range")),
        }
    }
    let name = name.unwrap_or_default();
    let id = id.ok_or_else(|| malformed("CommonType missing Id"))?;
    Ok((name, id))
}

fn parse_field_type(c: &mut Cursor<'_>) -> Result<FieldDef, GobError> {
    let mut name: Option<String> = None;
    let mut id: Option<i64> = None;
    let mut prev: i64 = -1;
    loop {
        if c.is_empty() {
            return Err(GobError::UnexpectedEof);
        }
        let delta = c.read_uint()?;
        if delta == 0 {
            break;
        }
        let delta = i64::try_from(delta).map_err(|_| malformed("field delta overflow"))?;
        let field = prev.checked_add(delta).ok_or_else(|| malformed("field index overflow"))?;
        prev = field;
        match field {
            0 => {
                let bytes = c.read_len_prefixed()?;
                let text = std::str::from_utf8(bytes).map_err(|_| GobError::InvalidUtf8)?;
                name = Some(text.to_owned());
            }
            1 => id = Some(c.read_int()?),
            _ => return Err(malformed("fieldType field out of range")),
        }
    }
    let name = name.ok_or_else(|| malformed("fieldType missing Name"))?;
    let id = id.ok_or_else(|| malformed("fieldType missing Id"))?;
    if name.is_empty() {
        return Err(malformed("fieldType has empty Name"));
    }
    Ok(FieldDef { name, id })
}

fn parse_struct_type(c: &mut Cursor<'_>) -> Result<(TypeDef, i64), GobError> {
    let mut common: Option<(String, i64)> = None;
    let mut fields: Option<Vec<FieldDef>> = None;
    let mut prev: i64 = -1;
    loop {
        if c.is_empty() {
            return Err(GobError::UnexpectedEof);
        }
        let delta = c.read_uint()?;
        if delta == 0 {
            break;
        }
        let delta = i64::try_from(delta).map_err(|_| malformed("field delta overflow"))?;
        let field = prev.checked_add(delta).ok_or_else(|| malformed("field index overflow"))?;
        prev = field;
        match field {
            0 => common = Some(parse_common_type(c)?),
            1 => {
                let count_u = c.read_uint()?;
                if count_u > c.remaining() as u64 || count_u > MAX_STRUCT_FIELDS as u64 {
                    return Err(malformed("struct field list exceeds limit"));
                }
                let count = count_u as usize;
                let mut list = Vec::with_capacity(count.min(64));
                let mut names = BTreeSet::new();
                for _ in 0..count {
                    let field = parse_field_type(c)?;
                    if !names.insert(field.name.clone()) {
                        return Err(malformed("duplicate field name in struct descriptor"));
                    }
                    list.push(field);
                }
                fields = Some(list);
            }
            _ => return Err(malformed("structType field out of range")),
        }
    }
    let (name, id) = common.ok_or_else(|| malformed("structType missing CommonType"))?;
    let fields = fields.ok_or_else(|| malformed("structType missing Field list"))?;
    if fields.is_empty() {
        return Err(malformed("structType has no fields"));
    }
    Ok((TypeDef::Struct { name, fields }, id))
}

fn parse_slice_type(c: &mut Cursor<'_>) -> Result<(TypeDef, i64), GobError> {
    let mut common: Option<(String, i64)> = None;
    let mut elem: Option<i64> = None;
    let mut prev: i64 = -1;
    loop {
        if c.is_empty() {
            return Err(GobError::UnexpectedEof);
        }
        let delta = c.read_uint()?;
        if delta == 0 {
            break;
        }
        let delta = i64::try_from(delta).map_err(|_| malformed("field delta overflow"))?;
        let field = prev.checked_add(delta).ok_or_else(|| malformed("field index overflow"))?;
        prev = field;
        match field {
            0 => common = Some(parse_common_type(c)?),
            1 => elem = Some(c.read_int()?),
            _ => return Err(malformed("sliceType field out of range")),
        }
    }
    let (name, id) = common.ok_or_else(|| malformed("sliceType missing CommonType"))?;
    let elem = elem.ok_or_else(|| malformed("sliceType missing Elem"))?;
    Ok((TypeDef::Slice { name, elem }, id))
}

fn parse_map_type(c: &mut Cursor<'_>) -> Result<(TypeDef, i64), GobError> {
    let mut common: Option<(String, i64)> = None;
    let mut key: Option<i64> = None;
    let mut elem: Option<i64> = None;
    let mut prev: i64 = -1;
    loop {
        if c.is_empty() {
            return Err(GobError::UnexpectedEof);
        }
        let delta = c.read_uint()?;
        if delta == 0 {
            break;
        }
        let delta = i64::try_from(delta).map_err(|_| malformed("field delta overflow"))?;
        let field = prev.checked_add(delta).ok_or_else(|| malformed("field index overflow"))?;
        prev = field;
        match field {
            0 => common = Some(parse_common_type(c)?),
            1 => key = Some(c.read_int()?),
            2 => elem = Some(c.read_int()?),
            _ => return Err(malformed("mapType field out of range")),
        }
    }
    let (name, id) = common.ok_or_else(|| malformed("mapType missing CommonType"))?;
    let key = key.ok_or_else(|| malformed("mapType missing Key"))?;
    let elem = elem.ok_or_else(|| malformed("mapType missing Elem"))?;
    Ok((TypeDef::Map { name, key, elem }, id))
}

fn parse_wire_type(c: &mut Cursor<'_>, declared_id: i64) -> Result<TypeDef, GobError> {
    let mut parsed: Option<(TypeDef, i64)> = None;
    let mut prev: i64 = -1;
    loop {
        if c.is_empty() {
            return Err(GobError::UnexpectedEof);
        }
        let delta = c.read_uint()?;
        if delta == 0 {
            break;
        }
        let delta = i64::try_from(delta).map_err(|_| malformed("wireType field delta overflow"))?;
        let field = prev.checked_add(delta).ok_or_else(|| malformed("wireType field overflow"))?;
        prev = field;
        if parsed.is_some() {
            return Err(malformed("wireType has multiple type kinds"));
        }
        match field {
            0 => return Err(GobError::UnsupportedType("array".into())),
            1 => parsed = Some(parse_slice_type(c)?),
            2 => parsed = Some(parse_struct_type(c)?),
            3 => parsed = Some(parse_map_type(c)?),
            4 => return Err(GobError::UnsupportedType("GobEncoder".into())),
            5 => return Err(GobError::UnsupportedType("BinaryMarshaler".into())),
            6 => return Err(GobError::UnsupportedType("TextMarshaler".into())),
            _ => return Err(malformed("wireType field out of range")),
        }
    }
    let (def, embedded_id) = parsed.ok_or_else(|| malformed("wireType has no type kind"))?;
    if embedded_id != declared_id {
        return Err(malformed(format!("descriptor id {embedded_id} != declared id {declared_id}")));
    }
    Ok(def)
}

fn validate_type_ref(
    id: i64,
    types: &BTreeMap<i64, TypeDef>,
    seen: &mut BTreeSet<i64>,
    depth: usize,
) -> Result<(), GobError> {
    match id {
        1 | 2 | 3 | 5 | 6 => return Ok(()),
        4 => return Err(GobError::UnsupportedType("float".into())),
        7 => return Err(GobError::UnsupportedType("complex".into())),
        8 => return Err(GobError::UnsupportedType("interface".into())),
        _ => {}
    }
    let def = types.get(&id).ok_or(GobError::UnknownType(id))?;
    if !seen.insert(id) {
        return Ok(());
    }
    if depth > MAX_NESTING {
        return Err(malformed("type dependency depth exceeds cap"));
    }
    match def {
        TypeDef::Struct { fields, .. } => {
            for field in fields {
                validate_type_ref(field.id, types, seen, depth + 1)?;
            }
        }
        TypeDef::Slice { elem, .. } => validate_type_ref(*elem, types, seen, depth + 1)?,
        TypeDef::Map { key, elem, .. } => {
            validate_type_ref(*key, types, seen, depth + 1)?;
            validate_type_ref(*elem, types, seen, depth + 1)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Generic decoded value
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
enum Value {
    Bool(bool),
    Int(i64),
    Uint(u64),
    Bytes(Vec<u8>),
    String(Vec<u8>),
    Struct(Vec<(String, Value)>),
    Slice(Vec<Value>),
    Map(Vec<(Value, Value)>),
}

fn decode_value(
    c: &mut Cursor<'_>,
    type_id: i64,
    types: &BTreeMap<i64, TypeDef>,
    depth: usize,
) -> Result<Value, GobError> {
    if depth > MAX_NESTING {
        return Err(malformed("nesting depth exceeds cap"));
    }
    match type_id {
        1 => Ok(Value::Bool(c.read_uint()? != 0)),
        2 => Ok(Value::Int(c.read_int()?)),
        3 => Ok(Value::Uint(c.read_uint()?)),
        4 => Err(GobError::UnsupportedType("float".into())),
        5 => Ok(Value::Bytes(c.read_len_prefixed()?.to_vec())),
        6 => Ok(Value::String(c.read_len_prefixed()?.to_vec())),
        7 => Err(GobError::UnsupportedType("complex".into())),
        8 => Err(GobError::UnsupportedType("interface".into())),
        _ => {
            let def = types.get(&type_id).ok_or(GobError::UnknownType(type_id))?;
            match def {
                TypeDef::Struct { fields, .. } => {
                    let mut out = Vec::new();
                    let mut prev: i64 = -1;
                    loop {
                        if c.is_empty() {
                            return Err(GobError::UnexpectedEof);
                        }
                        let delta_u = c.read_uint()?;
                        if delta_u == 0 {
                            break;
                        }
                        let delta = i64::try_from(delta_u)
                            .map_err(|_| malformed("field delta overflow"))?;
                        let index = prev
                            .checked_add(delta)
                            .ok_or_else(|| malformed("field index overflow"))?;
                        if index < 0 {
                            return Err(malformed("negative field index"));
                        }
                        prev = index;
                        let index = usize::try_from(index)
                            .map_err(|_| malformed("field index out of range"))?;
                        let field = fields
                            .get(index)
                            .ok_or_else(|| malformed("field number out of range"))?;
                        let value = decode_value(c, field.id, types, depth + 1)?;
                        out.push((field.name.clone(), value));
                    }
                    Ok(Value::Struct(out))
                }
                TypeDef::Slice { elem, .. } => {
                    let count = c.read_uint()?;
                    if count > c.remaining() as u64 || count > MAX_COLLECTION_ITEMS as u64 {
                        return Err(malformed("slice length exceeds limit"));
                    }
                    let count = count as usize;
                    let mut out = Vec::with_capacity(count.min(1024));
                    for _ in 0..count {
                        out.push(decode_value(c, *elem, types, depth + 1)?);
                    }
                    Ok(Value::Slice(out))
                }
                TypeDef::Map { key, elem, .. } => {
                    let count = c.read_uint()?;
                    if count > (c.remaining() as u64) / 2 || count > MAX_COLLECTION_ITEMS as u64 {
                        return Err(malformed("map length exceeds limit"));
                    }
                    let count = count as usize;
                    let mut out = Vec::with_capacity(count.min(1024));
                    for _ in 0..count {
                        let k = decode_value(c, *key, types, depth + 1)?;
                        let v = decode_value(c, *elem, types, depth + 1)?;
                        out.push((k, v));
                    }
                    Ok(Value::Map(out))
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Typed conversion from decoded Values
// ---------------------------------------------------------------------------

fn struct_fields<'a>(value: &'a Value, what: &str) -> Result<&'a [(String, Value)], GobError> {
    match value {
        Value::Struct(fields) => Ok(fields),
        _ => Err(type_mismatch(format!("{what} must be a struct"))),
    }
}

fn find_field<'a>(fields: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    fields.iter().find(|(field_name, _)| field_name == name).map(|(_, value)| value)
}

fn require_known(
    fields: &[(String, Value)],
    known: &[&str],
    struct_name: &str,
) -> Result<(), GobError> {
    if fields.is_empty() {
        return Ok(());
    }
    if fields.iter().any(|(name, _)| known.contains(&name.as_str())) {
        Ok(())
    } else {
        Err(type_mismatch(format!("no fields of {struct_name} matched")))
    }
}

fn as_i64(value: &Value, field: &str) -> Result<i64, GobError> {
    match value {
        Value::Int(i) => Ok(*i),
        _ => Err(type_mismatch(format!("{field} is not an int"))),
    }
}

fn as_u64(value: &Value, field: &str) -> Result<u64, GobError> {
    match value {
        Value::Uint(u) => Ok(*u),
        _ => Err(type_mismatch(format!("{field} is not a uint"))),
    }
}

fn as_bool(value: &Value, field: &str) -> Result<bool, GobError> {
    match value {
        Value::Bool(b) => Ok(*b),
        _ => Err(type_mismatch(format!("{field} is not a bool"))),
    }
}

fn as_utf8(bytes: &[u8]) -> Result<String, GobError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| GobError::InvalidUtf8)
}

fn as_string(value: &Value, field: &str) -> Result<String, GobError> {
    match value {
        Value::String(bytes) => as_utf8(bytes),
        _ => Err(type_mismatch(format!("{field} is not a string"))),
    }
}

fn as_string_bytes(value: &Value, field: &str) -> Result<Vec<u8>, GobError> {
    match value {
        Value::String(bytes) => Ok(bytes.clone()),
        _ => Err(type_mismatch(format!("{field} is not a string"))),
    }
}

fn as_bytes(value: &Value, field: &str) -> Result<Vec<u8>, GobError> {
    match value {
        Value::Bytes(bytes) => Ok(bytes.clone()),
        _ => Err(type_mismatch(format!("{field} is not bytes"))),
    }
}

fn opt_i64(fields: &[(String, Value)], name: &str) -> Result<i64, GobError> {
    match find_field(fields, name) {
        Some(value) => as_i64(value, name),
        None => Ok(0),
    }
}

fn opt_u64(fields: &[(String, Value)], name: &str) -> Result<u64, GobError> {
    match find_field(fields, name) {
        Some(value) => as_u64(value, name),
        None => Ok(0),
    }
}

fn opt_bool(fields: &[(String, Value)], name: &str) -> Result<bool, GobError> {
    match find_field(fields, name) {
        Some(value) => as_bool(value, name),
        None => Ok(false),
    }
}

fn opt_string(fields: &[(String, Value)], name: &str) -> Result<String, GobError> {
    match find_field(fields, name) {
        Some(value) => as_string(value, name),
        None => Ok(String::new()),
    }
}

fn opt_string_slice(fields: &[(String, Value)], name: &str) -> Result<Vec<String>, GobError> {
    let Some(value) = find_field(fields, name) else {
        return Ok(Vec::new());
    };
    let Value::Slice(items) = value else {
        return Err(type_mismatch(format!("{name} is not a slice")));
    };
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        out.push(as_string(item, name)?);
    }
    Ok(out)
}

fn opt_bytes(fields: &[(String, Value)], name: &str) -> Result<Vec<u8>, GobError> {
    match find_field(fields, name) {
        Some(value) => as_bytes(value, name),
        None => Ok(Vec::new()),
    }
}

fn opt_string_map(
    fields: &[(String, Value)],
    name: &str,
) -> Result<BTreeMap<String, String>, GobError> {
    let Some(value) = find_field(fields, name) else {
        return Ok(BTreeMap::new());
    };
    let Value::Map(pairs) = value else {
        return Err(type_mismatch(format!("{name} is not a map")));
    };
    let mut out = BTreeMap::new();
    for (key, value) in pairs {
        let key = as_string(key, name)?;
        let value = as_string(value, name)?;
        if out.insert(key, value).is_some() {
            return Err(type_mismatch(format!("duplicate key in {name}")));
        }
    }
    Ok(out)
}

fn opt_process_map(
    fields: &[(String, Value)],
    name: &str,
) -> Result<BTreeMap<i64, Process>, GobError> {
    let Some(value) = find_field(fields, name) else {
        return Ok(BTreeMap::new());
    };
    let Value::Map(pairs) = value else {
        return Err(type_mismatch(format!("{name} is not a map")));
    };
    let mut out = BTreeMap::new();
    for (key, value) in pairs {
        let key = as_i64(key, name)?;
        let process = value_to_process(value)?;
        if out.insert(key, process).is_some() {
            return Err(type_mismatch(format!("duplicate key in {name}")));
        }
    }
    Ok(out)
}

fn value_to_process(value: &Value) -> Result<Process, GobError> {
    let fields = struct_fields(value, "Process")?;
    require_known(fields, &["PID", "Command"], "Process")?;
    Ok(Process { pid: opt_i64(fields, "PID")?, command: opt_string_slice(fields, "Command")? })
}

fn value_to_response(value: &Value) -> Result<Response, GobError> {
    let fields = struct_fields(value, "Response")?;
    require_known(fields, &["ID", "Stdout", "Stderr", "ExitCode", "RecordExitCode"], "Response")?;
    Ok(Response {
        id: opt_i64(fields, "ID")?,
        stdout: match find_field(fields, "Stdout") {
            Some(v) => as_string_bytes(v, "Stdout")?,
            None => Vec::new(),
        },
        stderr: match find_field(fields, "Stderr") {
            Some(v) => as_string_bytes(v, "Stderr")?,
            None => Vec::new(),
        },
        exit_code: opt_i64(fields, "ExitCode")?,
        record_exit_code: opt_bool(fields, "RecordExitCode")?,
    })
}

fn value_to_file(value: &Value) -> Result<File, GobError> {
    let fields = struct_fields(value, "File")?;
    require_known(
        fields,
        &["ID", "Name", "Perm", "Update", "Data", "Offset", "EOF", "Size", "Hash", "Unchanged"],
        "File",
    )?;
    let perm_u = opt_u64(fields, "Perm")?;
    let perm = u32::try_from(perm_u).map_err(|_| type_mismatch("File.Perm out of range"))?;
    let data = match find_field(fields, "Data") {
        Some(v) => Some(as_bytes(v, "Data")?),
        None => None,
    };
    Ok(File {
        id: opt_i64(fields, "ID")?,
        name: opt_string(fields, "Name")?,
        perm,
        update: opt_bool(fields, "Update")?,
        data,
        offset: opt_i64(fields, "Offset")?,
        eof: opt_bool(fields, "EOF")?,
        size: opt_i64(fields, "Size")?,
        hash: opt_string(fields, "Hash")?,
        unchanged: opt_bool(fields, "Unchanged")?,
    })
}

fn value_to_filter(value: &Value) -> Result<Filter, GobError> {
    let fields = struct_fields(value, "Filter")?;
    require_known(fields, &["UUID", "Hostname", "Arch", "OS", "MAC", "IP", "Tags"], "Filter")?;
    Ok(Filter {
        uuid: opt_string(fields, "UUID")?,
        hostname: opt_string(fields, "Hostname")?,
        arch: opt_string(fields, "Arch")?,
        os: opt_string(fields, "OS")?,
        mac: opt_string(fields, "MAC")?,
        ip: opt_string(fields, "IP")?,
        tags: opt_string_map(fields, "Tags")?,
    })
}

fn value_to_conn_test(value: &Value) -> Result<ConnTest, GobError> {
    let fields = struct_fields(value, "ConnTest")?;
    require_known(fields, &["Endpoint", "Wait", "Packet"], "ConnTest")?;
    Ok(ConnTest {
        endpoint: opt_string(fields, "Endpoint")?,
        wait: opt_i64(fields, "Wait")?,
        packet: opt_bytes(fields, "Packet")?,
    })
}

fn value_to_command(value: &Value) -> Result<Command, GobError> {
    let fields = struct_fields(value, "Command")?;
    require_known(
        fields,
        &[
            "ID",
            "Serial",
            "Background",
            "Command",
            "FilesSend",
            "FilesRecv",
            "ConnTest",
            "PID",
            "KillAll",
            "Level",
            "Filter",
            "CheckedIn",
            "Issued",
            "Prefix",
            "Once",
            "Stdin",
            "Stdout",
            "Stderr",
            "Session",
            "Timeout",
        ],
        "Command",
    )?;
    let conn_test = match find_field(fields, "ConnTest") {
        Some(v) => Some(value_to_conn_test(v)?),
        None => None,
    };
    let filter = match find_field(fields, "Filter") {
        Some(v) => Some(value_to_filter(v)?),
        None => None,
    };
    let level = match find_field(fields, "Level") {
        Some(v) => Some(as_i64(v, "Level")?),
        None => None,
    };
    Ok(Command {
        id: opt_i64(fields, "ID")?,
        serial: opt_u64(fields, "Serial")?,
        background: opt_bool(fields, "Background")?,
        command: opt_string_slice(fields, "Command")?,
        files_send: opt_string_slice(fields, "FilesSend")?,
        files_recv: opt_string_slice(fields, "FilesRecv")?,
        conn_test,
        pid: opt_i64(fields, "PID")?,
        kill_all: opt_string(fields, "KillAll")?,
        level,
        filter,
        checked_in: opt_string_slice(fields, "CheckedIn")?,
        issued: opt_i64(fields, "Issued")?,
        prefix: opt_string(fields, "Prefix")?,
        once: opt_bool(fields, "Once")?,
        stdin: opt_string(fields, "Stdin")?,
        stdout: opt_string(fields, "Stdout")?,
        stderr: opt_string(fields, "Stderr")?,
        session: opt_string(fields, "Session")?,
        timeout: opt_i64(fields, "Timeout")?,
    })
}

fn value_to_client(value: &Value) -> Result<Client, GobError> {
    let fields = struct_fields(value, "Client")?;
    require_known(
        fields,
        &[
            "UUID",
            "Arch",
            "OS",
            "Version",
            "Hostname",
            "IPs",
            "MACs",
            "Capabilities",
            "SHA256",
            "Processes",
            "Tags",
            "Responses",
            "LastCommandID",
        ],
        "Client",
    )?;
    let responses = match find_field(fields, "Responses") {
        Some(Value::Slice(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(value_to_response(item)?);
            }
            out
        }
        Some(_) => return Err(type_mismatch("Client.Responses is not a slice")),
        None => Vec::new(),
    };
    Ok(Client {
        uuid: opt_string(fields, "UUID")?,
        arch: opt_string(fields, "Arch")?,
        os: opt_string(fields, "OS")?,
        version: opt_string(fields, "Version")?,
        hostname: opt_string(fields, "Hostname")?,
        ips: opt_string_slice(fields, "IPs")?,
        macs: opt_string_slice(fields, "MACs")?,
        capabilities: opt_string_slice(fields, "Capabilities")?,
        sha256: opt_string(fields, "SHA256")?,
        processes: opt_process_map(fields, "Processes")?,
        tags: opt_string_map(fields, "Tags")?,
        responses,
        last_command_id: opt_i64(fields, "LastCommandID")?,
    })
}

fn value_to_commands_map(value: &Value) -> Result<BTreeMap<i64, Command>, GobError> {
    let Value::Map(pairs) = value else {
        return Err(type_mismatch("Message.Commands is not a map"));
    };
    let mut out = BTreeMap::new();
    for (key, value) in pairs {
        let key = as_i64(key, "Commands key")?;
        let command = value_to_command(value)?;
        if out.insert(key, command).is_some() {
            return Err(type_mismatch("duplicate key in Message.Commands"));
        }
    }
    Ok(out)
}

fn value_to_message(value: &Value) -> Result<Message, GobError> {
    let fields = struct_fields(value, "Message")?;
    require_known(
        fields,
        &[
            "Type", "UUID", "Error", "Commands", "Client", "File", "Tunnel", "Pipe", "PipeMode",
            "PipeData", "UfsMode", "Version",
        ],
        "Message",
    )?;
    let commands = match find_field(fields, "Commands") {
        Some(v) => value_to_commands_map(v)?,
        None => BTreeMap::new(),
    };
    let client = match find_field(fields, "Client") {
        Some(v) => Some(value_to_client(v)?),
        None => None,
    };
    let file = match find_field(fields, "File") {
        Some(v) => Some(value_to_file(v)?),
        None => None,
    };
    Ok(Message {
        msg_type: opt_i64(fields, "Type")?,
        uuid: opt_string(fields, "UUID")?,
        error: opt_string(fields, "Error")?,
        commands,
        client,
        file,
        tunnel: opt_bytes(fields, "Tunnel")?,
        pipe: opt_string(fields, "Pipe")?,
        pipe_mode: opt_i64(fields, "PipeMode")?,
        pipe_data: opt_string(fields, "PipeData")?,
        ufs_mode: opt_i64(fields, "UfsMode")?,
        version: opt_string(fields, "Version")?,
    })
}

// ---------------------------------------------------------------------------
// Stream decoder
// ---------------------------------------------------------------------------

/// Gob stream decoder for `ron.Message`, with a per-stream remote type table.
pub struct GobDecoder<R: Read> {
    reader: R,
    types: BTreeMap<i64, TypeDef>,
    type_bytes: usize,
    max_message_size: usize,
}

impl<R: Read> GobDecoder<R> {
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            types: BTreeMap::new(),
            type_bytes: 0,
            max_message_size: MAX_GOB_MESSAGE_BYTES,
        }
    }

    pub fn with_max_message_size(mut self, max: usize) -> Self {
        self.max_message_size = max;
        self
    }

    pub fn get_ref(&self) -> &R {
        &self.reader
    }

    pub fn get_mut(&mut self) -> &mut R {
        &mut self.reader
    }

    pub fn into_inner(self) -> R {
        self.reader
    }

    pub fn type_count(&self) -> usize {
        self.types.len()
    }

    fn read_frame(&mut self) -> Result<Vec<u8>, GobError> {
        let mut first = [0u8; 1];
        loop {
            match self.reader.read(&mut first) {
                Ok(0) => return Err(GobError::Eof),
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(GobError::Io(e)),
            }
        }
        let first_byte = first[0];
        let len = if first_byte <= 0x7f {
            first_byte as u64
        } else {
            let width = (0u8.wrapping_sub(first_byte)) as i32;
            if !(1..=8).contains(&width) {
                return Err(GobError::BadUint);
            }
            let mut buf = [0u8; 8];
            let width = width as usize;
            read_exact_gob(&mut self.reader, &mut buf[..width])?;
            let mut value = 0u64;
            for &b in &buf[..width] {
                value = (value << 8) | b as u64;
            }
            value
        };
        if len > self.max_message_size as u64 {
            return Err(GobError::MessageTooLarge(len));
        }
        let len = len as usize;
        let mut payload = vec![0u8; len];
        if len > 0 {
            read_exact_gob(&mut self.reader, &mut payload)?;
        }
        Ok(payload)
    }

    fn validate_types(&self) -> Result<(), GobError> {
        for id in self.types.keys() {
            let mut seen = BTreeSet::new();
            validate_type_ref(*id, &self.types, &mut seen, 0)?;
        }
        Ok(())
    }

    /// Decode the next `ron.Message` (consuming any type definition frames
    /// that precede it).  Returns [`GobError::Eof`] on a clean frame
    /// boundary.
    pub fn decode_message(&mut self) -> Result<Message, GobError> {
        let mut saw_defs = false;
        loop {
            let payload = match self.read_frame() {
                Ok(payload) => payload,
                Err(GobError::Eof) if saw_defs => return Err(GobError::UnexpectedEof),
                Err(e) => return Err(e),
            };
            let mut cursor = Cursor::new(&payload);
            let id = cursor.read_int()?;
            if id < 0 {
                let type_id = id.checked_neg().ok_or_else(|| GobError::InvalidTypeId(id))?;
                if !(64..=i32::MAX as i64).contains(&type_id) {
                    return Err(GobError::InvalidTypeId(type_id));
                }
                if self.types.contains_key(&type_id) {
                    return Err(GobError::DuplicateType(type_id));
                }
                if self.types.len() >= MAX_TYPE_DEFINITIONS {
                    return Err(malformed("too many type definitions"));
                }
                self.type_bytes = self
                    .type_bytes
                    .checked_add(payload.len())
                    .filter(|total| *total <= MAX_TYPE_BYTES)
                    .ok_or_else(|| malformed("type definition bytes exceed cap"))?;
                let def = parse_wire_type(&mut cursor, type_id)?;
                if cursor.remaining() != 0 {
                    return Err(GobError::TrailingBytes);
                }
                self.types.insert(type_id, def);
                saw_defs = true;
                continue;
            }
            if id <= 0 {
                return Err(GobError::InvalidTypeId(id));
            }
            self.validate_types()?;
            let def = self.types.get(&id).ok_or(GobError::UnknownType(id))?;
            if !matches!(def, TypeDef::Struct { .. }) || def.name() != "Message" {
                return Err(GobError::UnsupportedType(format!(
                    "top-level type {} (id {id})",
                    def.name()
                )));
            }
            let value = decode_value(&mut cursor, id, &self.types, 0)?;
            if cursor.remaining() != 0 {
                return Err(GobError::TrailingBytes);
            }
            return value_to_message(&value);
        }
    }
}

fn read_exact_gob<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), GobError> {
    let mut offset = 0usize;
    while offset < buf.len() {
        match reader.read(&mut buf[offset..]) {
            Ok(0) => return Err(GobError::UnexpectedEof),
            Ok(n) => offset += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(GobError::Io(e)),
        }
    }
    Ok(())
}
