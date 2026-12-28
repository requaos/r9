//! Dual-framing codec for `/dev/virtio-ports/cc`.
//!
//! Every message is detected by its leading byte: `0x4D` (`'M'`) starts a
//! binary `MMCC` packet (20-byte header plus a typed payload), and `0x7B`
//! (`'{'`) starts one newline-delimited JSON object.  All decoders are
//! bounds-checked and return `io::Error` on truncated or malformed input.

use std::io::{self, BufRead, Read, Write};

/// Binary frame magic.
pub const PROTOCOL_MAGIC: [u8; 4] = *b"MMCC";
/// Binary protocol version.
pub const PROTOCOL_VERSION: u8 = 1;
/// The fixed binary header length.
pub const HEADER_LEN: usize = 20;
/// The largest accepted frame payload (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

pub const OP_PING: u8 = 0x01;
pub const OP_EXEC: u8 = 0x02;
pub const OP_FILE_PUT: u8 = 0x03;
pub const OP_FILE_GET: u8 = 0x04;
pub const OP_KILL: u8 = 0x05;
pub const OP_RESP: u8 = 0x80;

/// Spawn detached and answer with the child pid.
pub const FLAG_BACKGROUND: u16 = 0x0001;
/// Allow an absolute path under the testbed roots.
pub const FLAG_ABS_TESTBED: u16 = 0x0002;

/// The binary response metadata length (`exit_code || stdout_len || stderr_len`).
pub const RESPONSE_META_LEN: usize = 12;

/// TLV tags used by auxiliary payloads.
pub const TLV_CMD: u16 = 1;
pub const TLV_PATH: u16 = 2;
pub const TLV_DATA: u16 = 3;
pub const TLV_MODE: u16 = 4;
pub const TLV_PID: u16 = 5;
pub const TLV_EXIT_CODE: u16 = 6;
pub const TLV_STDOUT: u16 = 7;
pub const TLV_STDERR: u16 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireFormat {
    BinaryMmcc,
    Ndjson,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CcRequest {
    Ping { id: u64 },
    Exec { id: u64, cmd: String, background: bool },
    FilePut { id: u64, path: String, mode: u32, data: Vec<u8>, allow_testbed_abs: bool },
    FileGet { id: u64, path: String },
    Kill { id: u64, pid: u32 },
    Status { id: u64 },
}

impl CcRequest {
    pub fn id(&self) -> u64 {
        match self {
            CcRequest::Ping { id }
            | CcRequest::Exec { id, .. }
            | CcRequest::FilePut { id, .. }
            | CcRequest::FileGet { id, .. }
            | CcRequest::Kill { id, .. }
            | CcRequest::Status { id } => *id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CcResponse {
    pub id: u64,
    pub exit_code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub pid: Option<u32>,
}

impl CcResponse {
    pub fn ok(id: u64, stdout: impl Into<Vec<u8>>) -> Self {
        Self { id, exit_code: 0, stdout: stdout.into(), stderr: Vec::new(), pid: None }
    }

    pub fn error(id: u64, message: impl AsRef<str>) -> Self {
        let mut stderr = message.as_ref().as_bytes().to_vec();
        if !stderr.ends_with(b"\n") {
            stderr.push(b'\n');
        }
        Self { id, exit_code: 1, stdout: Vec::new(), stderr, pid: None }
    }

    pub fn with_pid(mut self, pid: u32) -> Self {
        self.pid = Some(pid);
        self
    }
}

/// One bounds-checked TLV field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TlvField<'a> {
    pub tag: u16,
    pub value: &'a [u8],
}

/// Encode `(tag, value)` pairs as `tag[2 LE] || len[4 LE] || value`.
pub fn encode_tlv(fields: &[(u16, &[u8])]) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    for (tag, value) in fields {
        let len = u32::try_from(value.len())
            .map_err(|_| invalid("TLV value exceeds the 32-bit length field"))?;
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(value);
    }
    Ok(out)
}

/// Decode a TLV payload; a truncated tag, length or value is refused.
pub fn decode_tlv(payload: &[u8]) -> io::Result<Vec<TlvField<'_>>> {
    let mut fields = Vec::new();
    let mut at = 0usize;
    while at < payload.len() {
        let header = payload.get(at..at + 6).ok_or_else(|| invalid("truncated TLV header"))?;
        let tag = u16::from_le_bytes([header[0], header[1]]);
        let len = u32::from_le_bytes([header[2], header[3], header[4], header[5]]) as usize;
        let start = at + 6;
        let end = start.checked_add(len).ok_or_else(|| invalid("TLV length overflow"))?;
        let value = payload.get(start..end).ok_or_else(|| invalid("truncated TLV value"))?;
        fields.push(TlvField { tag, value });
        at = end;
    }
    Ok(fields)
}

/// Find one tag in a decoded TLV payload.
pub fn tlv_value<'a>(fields: &[TlvField<'a>], tag: u16) -> Option<&'a [u8]> {
    fields.iter().find(|field| field.tag == tag).map(|field| field.value)
}

/// Classify the first non-whitespace byte of a private connection probe.
/// `{` selects NDJSON, `M` selects binary `MMCC`; anything else (including
/// an empty prefix) is not a private frame.
pub fn classify_initial(bytes: &[u8]) -> Option<WireFormat> {
    let first = bytes.iter().find(|b| !matches!(**b, b'\n' | b'\r' | b' ' | b'\t'))?;
    match first {
        b'{' => Some(WireFormat::Ndjson),
        b'M' => Some(WireFormat::BinaryMmcc),
        _ => None,
    }
}

/// Read either a binary `MMCC` packet or one NDJSON line.
pub fn read_next_request<R: BufRead>(reader: &mut R) -> io::Result<(WireFormat, CcRequest)> {
    loop {
        let buf = reader.fill_buf()?;
        let Some(&lead) = buf.first() else {
            return Err(unexpected_eof("virtio port EOF"));
        };
        match lead {
            b'\n' | b'\r' | b' ' | b'\t' => reader.consume(1),
            b'{' => {
                let line = read_bounded_line(reader, MAX_FRAME_BYTES)?;
                let text =
                    std::str::from_utf8(&line).map_err(|_| invalid("NDJSON frame is not UTF-8"))?;
                return Ok((WireFormat::Ndjson, parse_ndjson_request(text)?));
            }
            b'M' => return Ok((WireFormat::BinaryMmcc, read_binary_mmcc(reader)?)),
            other => {
                return Err(invalid(format!("unrecognized frame lead byte 0x{other:02x}")));
            }
        }
    }
}

fn read_bounded_line<R: BufRead>(reader: &mut R, limit: usize) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return if out.is_empty() { Err(unexpected_eof("virtio port EOF")) } else { Ok(out) };
        }
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len() + pos + 1 > limit {
                return Err(invalid("NDJSON frame exceeds the 16 MiB cap"));
            }
            out.extend_from_slice(&buf[..pos]);
            reader.consume(pos + 1);
            strip_cr(&mut out);
            return Ok(out);
        }
        if out.len() + buf.len() > limit {
            return Err(invalid("NDJSON frame exceeds the 16 MiB cap"));
        }
        let n = buf.len();
        out.extend_from_slice(buf);
        reader.consume(n);
    }
}

fn strip_cr(line: &mut Vec<u8>) {
    if line.last() == Some(&b'\r') {
        line.pop();
    }
}

fn read_binary_mmcc<R: Read>(reader: &mut R) -> io::Result<CcRequest> {
    let mut hdr = [0u8; HEADER_LEN];
    reader.read_exact(&mut hdr)?;
    if hdr[0..4] != PROTOCOL_MAGIC {
        return Err(invalid("bad MMCC magic"));
    }
    if hdr[4] != PROTOCOL_VERSION {
        return Err(invalid("unsupported MMCC version"));
    }
    let opcode = hdr[5];
    let flags = u16::from_le_bytes([hdr[6], hdr[7]]);
    let id =
        u64::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15]]);
    let payload_len = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]) as usize;
    if payload_len > MAX_FRAME_BYTES {
        return Err(invalid("MMCC frame exceeds the 16 MiB cap"));
    }
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        reader.read_exact(&mut payload)?;
    }
    decode_binary_request(id, opcode, flags, &payload)
}

fn decode_binary_request(id: u64, opcode: u8, flags: u16, payload: &[u8]) -> io::Result<CcRequest> {
    match opcode {
        OP_PING => Ok(CcRequest::Ping { id }),
        OP_EXEC => {
            let cmd = String::from_utf8(payload.to_vec())
                .map_err(|_| invalid("OP_EXEC payload is not UTF-8"))?;
            Ok(CcRequest::Exec { id, cmd, background: flags & FLAG_BACKGROUND != 0 })
        }
        OP_FILE_PUT => {
            let path_len = read_u16(payload, 0)? as usize;
            let mode = read_u32(payload, 2)?;
            let path_end =
                path_len.checked_add(6).ok_or_else(|| invalid("OP_FILE_PUT length overflow"))?;
            let path_bytes = payload
                .get(6..path_end)
                .ok_or_else(|| invalid("OP_FILE_PUT path out of bounds"))?;
            let path = String::from_utf8(path_bytes.to_vec())
                .map_err(|_| invalid("OP_FILE_PUT path is not UTF-8"))?;
            let data = payload
                .get(path_end..)
                .ok_or_else(|| invalid("OP_FILE_PUT data out of bounds"))?
                .to_vec();
            Ok(CcRequest::FilePut {
                id,
                path,
                mode,
                data,
                allow_testbed_abs: flags & FLAG_ABS_TESTBED != 0,
            })
        }
        OP_FILE_GET => {
            let path = String::from_utf8(payload.to_vec())
                .map_err(|_| invalid("OP_FILE_GET path is not UTF-8"))?;
            Ok(CcRequest::FileGet { id, path })
        }
        OP_KILL => {
            let pid = read_u32(payload, 0)?;
            Ok(CcRequest::Kill { id, pid })
        }
        other => Err(invalid(format!("unknown MMCC opcode 0x{other:02x}"))),
    }
}

impl WireFormat {
    /// Encode a request for tests and host-side harnesses.
    pub fn encode_request(self, req: &CcRequest) -> io::Result<Vec<u8>> {
        match self {
            WireFormat::BinaryMmcc => encode_mmcc_request(req),
            WireFormat::Ndjson => Ok(encode_ndjson_request(req).into_bytes()),
        }
    }
}

/// Encode one request packet with the 20-byte `MMCC` header.
pub fn encode_mmcc_request(req: &CcRequest) -> io::Result<Vec<u8>> {
    let (opcode, flags, payload) = match req {
        CcRequest::Ping { .. } => (OP_PING, 0u16, Vec::new()),
        CcRequest::Exec { cmd, background, .. } => {
            (OP_EXEC, if *background { FLAG_BACKGROUND } else { 0 }, cmd.as_bytes().to_vec())
        }
        CcRequest::FilePut { path, mode, data, allow_testbed_abs, .. } => {
            let path_len = u16::try_from(path.len())
                .map_err(|_| invalid("OP_FILE_PUT path exceeds 65535 bytes"))?;
            let mut payload = Vec::with_capacity(6 + path.len() + data.len());
            payload.extend_from_slice(&path_len.to_le_bytes());
            payload.extend_from_slice(&mode.to_le_bytes());
            payload.extend_from_slice(path.as_bytes());
            payload.extend_from_slice(data);
            (OP_FILE_PUT, if *allow_testbed_abs { FLAG_ABS_TESTBED } else { 0 }, payload)
        }
        CcRequest::FileGet { path, .. } => (OP_FILE_GET, 0, path.as_bytes().to_vec()),
        CcRequest::Kill { pid, .. } => (OP_KILL, 0, pid.to_le_bytes().to_vec()),
        CcRequest::Status { .. } => {
            return Err(invalid("status has no binary MMCC opcode"));
        }
    };
    if payload.len() > MAX_FRAME_BYTES {
        return Err(invalid("MMCC request exceeds the 16 MiB cap"));
    }
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(&PROTOCOL_MAGIC);
    out.push(PROTOCOL_VERSION);
    out.push(opcode);
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&req.id().to_le_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

/// Encode one request as a single NDJSON line (without the newline).
pub fn encode_ndjson_request(req: &CcRequest) -> String {
    let mut out = String::new();
    out.push_str("{\"id\":");
    out.push_str(&req.id().to_string());
    match req {
        CcRequest::Ping { .. } => out.push_str(",\"op\":\"ping\""),
        CcRequest::Exec { cmd, background, .. } => {
            out.push_str(",\"op\":\"exec\",\"cmd\":\"");
            json_escape_into(cmd, &mut out);
            out.push_str("\",\"bg\":");
            out.push_str(if *background { "true" } else { "false" });
        }
        CcRequest::FilePut { path, mode, data, allow_testbed_abs, .. } => {
            out.push_str(",\"op\":\"put_file\",\"path\":\"");
            json_escape_into(path, &mut out);
            out.push_str("\",\"mode\":");
            out.push_str(&mode.to_string());
            out.push_str(",\"abs\":");
            out.push_str(if *allow_testbed_abs { "true" } else { "false" });
            out.push_str(",\"data\":\"");
            json_escape_into(&String::from_utf8_lossy(data), &mut out);
            out.push('"');
        }
        CcRequest::FileGet { path, .. } => {
            out.push_str(",\"op\":\"get_file\",\"path\":\"");
            json_escape_into(path, &mut out);
            out.push('"');
        }
        CcRequest::Kill { pid, .. } => {
            out.push_str(",\"op\":\"kill\",\"pid\":");
            out.push_str(&pid.to_string());
        }
        CcRequest::Status { .. } => out.push_str(",\"op\":\"status\""),
    }
    out.push('}');
    out
}

/// Write the response in the framing of the request that produced it.
pub fn write_response<W: Write>(
    writer: &mut W,
    format: WireFormat,
    response: &CcResponse,
) -> io::Result<()> {
    match format {
        WireFormat::BinaryMmcc => write_binary_response(writer, response),
        WireFormat::Ndjson => write_ndjson_response(writer, response),
    }
}

/// The binary `OP_RESP` packet the minimega bridge decodes.
pub fn write_binary_response<W: Write>(writer: &mut W, response: &CcResponse) -> io::Result<()> {
    let total = RESPONSE_META_LEN
        .checked_add(response.stdout.len())
        .and_then(|n| n.checked_add(response.stderr.len()))
        .ok_or_else(|| invalid("response size overflow"))?;
    if total > MAX_FRAME_BYTES {
        return Err(invalid("response exceeds the 16 MiB cap"));
    }
    let mut hdr = [0u8; HEADER_LEN];
    hdr[0..4].copy_from_slice(&PROTOCOL_MAGIC);
    hdr[4] = PROTOCOL_VERSION;
    hdr[5] = OP_RESP;
    hdr[8..16].copy_from_slice(&response.id.to_le_bytes());
    hdr[16..20].copy_from_slice(&(total as u32).to_le_bytes());

    let mut meta = [0u8; RESPONSE_META_LEN];
    meta[0..4].copy_from_slice(&response.exit_code.to_le_bytes());
    meta[4..8].copy_from_slice(&(response.stdout.len() as u32).to_le_bytes());
    meta[8..12].copy_from_slice(&(response.stderr.len() as u32).to_le_bytes());

    writer.write_all(&hdr)?;
    writer.write_all(&meta)?;
    writer.write_all(&response.stdout)?;
    writer.write_all(&response.stderr)?;
    writer.flush()
}

/// The single-line NDJSON response.
pub fn write_ndjson_response<W: Write>(writer: &mut W, response: &CcResponse) -> io::Result<()> {
    let line = encode_ndjson_response(response);
    writer.write_all(line.as_bytes())?;
    writer.flush()
}

pub fn encode_ndjson_response(response: &CcResponse) -> String {
    let stdout = String::from_utf8_lossy(&response.stdout);
    let stderr = String::from_utf8_lossy(&response.stderr);
    let mut out = String::with_capacity(64 + stdout.len() + stderr.len());
    out.push_str("{\"id\":");
    out.push_str(&response.id.to_string());
    out.push_str(",\"code\":");
    out.push_str(&response.exit_code.to_string());
    out.push_str(",\"stdout\":\"");
    json_escape_into(&stdout, &mut out);
    out.push_str("\",\"stderr\":\"");
    json_escape_into(&stderr, &mut out);
    out.push('"');
    if let Some(pid) = response.pid {
        out.push_str(",\"pid\":");
        out.push_str(&pid.to_string());
    }
    out.push_str("}\n");
    out
}

fn json_escape_into(src: &str, out: &mut String) {
    for ch in src.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
}

// ---------------------------------------------------------------------------
// NDJSON parsing (zero dependencies)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
enum JsonValue {
    Str(String),
    Num(u64),
    Bool(bool),
    Null,
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(text: &'a str) -> Self {
        Self { bytes: text.as_bytes(), pos: 0 }
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while matches!(self.bytes.get(self.pos), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, wanted: u8) -> io::Result<()> {
        match self.bump() {
            Some(byte) if byte == wanted => Ok(()),
            _ => Err(invalid("malformed NDJSON object")),
        }
    }

    fn parse_object(&mut self) -> io::Result<Vec<(String, JsonValue)>> {
        self.skip_ws();
        self.expect(b'{')?;
        let mut fields = Vec::new();
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(fields);
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect(b':')?;
            self.skip_ws();
            let value = self.parse_value()?;
            fields.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => break,
                _ => return Err(invalid("malformed NDJSON object")),
            }
        }
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(invalid("trailing bytes after the NDJSON object"));
        }
        Ok(fields)
    }

    fn parse_value(&mut self) -> io::Result<JsonValue> {
        match self.bytes.get(self.pos) {
            Some(b'"') => self.parse_string().map(JsonValue::Str),
            Some(b't') => {
                self.parse_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            Some(b'f') => {
                self.parse_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            Some(b'n') => {
                self.parse_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            Some(b'0'..=b'9') => self.parse_number().map(JsonValue::Num),
            _ => Err(invalid("unsupported NDJSON value")),
        }
    }

    fn parse_literal(&mut self, literal: &[u8]) -> io::Result<()> {
        let end = self.pos.checked_add(literal.len()).ok_or_else(|| invalid("NDJSON overflow"))?;
        let got =
            self.bytes.get(self.pos..end).ok_or_else(|| invalid("truncated NDJSON literal"))?;
        if got != literal {
            return Err(invalid("malformed NDJSON literal"));
        }
        self.pos = end;
        Ok(())
    }

    fn parse_number(&mut self) -> io::Result<u64> {
        let start = self.pos;
        while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
        let text =
            self.bytes.get(start..self.pos).ok_or_else(|| invalid("truncated NDJSON number"))?;
        let text = std::str::from_utf8(text).map_err(|_| invalid("bad NDJSON number"))?;
        text.parse().map_err(|_| invalid("bad NDJSON number"))
    }

    fn parse_string(&mut self) -> io::Result<String> {
        self.expect(b'"')?;
        let start = self.pos;
        let mut escaped = false;
        while let Some(byte) = self.bump() {
            if escaped {
                escaped = false;
                continue;
            }
            match byte {
                b'\\' => escaped = true,
                b'"' => {
                    let end = self.pos - 1;
                    let raw = self
                        .bytes
                        .get(start..end)
                        .ok_or_else(|| invalid("truncated NDJSON string"))?;
                    return unescape_json(raw);
                }
                _ => {}
            }
        }
        Err(invalid("unterminated NDJSON string"))
    }
}

fn unescape_json(raw: &[u8]) -> io::Result<String> {
    let mut out = Vec::with_capacity(raw.len());
    let mut at = 0usize;
    while at < raw.len() {
        let byte = raw[at];
        if byte != b'\\' {
            if byte < 0x20 {
                return Err(invalid("control byte in NDJSON string"));
            }
            out.push(byte);
            at += 1;
            continue;
        }
        at += 1;
        let escape = *raw.get(at).ok_or_else(|| invalid("truncated NDJSON escape"))?;
        at += 1;
        match escape {
            b'"' => out.push(b'"'),
            b'\\' => out.push(b'\\'),
            b'/' => out.push(b'/'),
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'u' => {
                let (ch, used) = parse_unicode_escape(raw, at)?;
                at += used;
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
            _ => return Err(invalid("bad NDJSON escape")),
        }
    }
    String::from_utf8(out).map_err(|_| invalid("NDJSON string is not UTF-8"))
}

fn parse_unicode_escape(raw: &[u8], at: usize) -> io::Result<(char, usize)> {
    let first = parse_hex_quad(raw, at)?;
    if (0xD800..=0xDBFF).contains(&first) {
        if raw.get(at + 4) != Some(&b'\\') || raw.get(at + 5) != Some(&b'u') {
            return Err(invalid("lone high surrogate in NDJSON string"));
        }
        let second = parse_hex_quad(raw, at + 6)?;
        if !(0xDC00..=0xDFFF).contains(&second) {
            return Err(invalid("bad low surrogate in NDJSON string"));
        }
        let code = 0x1_0000 + (((first - 0xD800) as u32) << 10) + (second - 0xDC00) as u32;
        let ch = char::from_u32(code).ok_or_else(|| invalid("bad NDJSON code point"))?;
        Ok((ch, 10))
    } else {
        let ch = char::from_u32(first as u32).ok_or_else(|| invalid("bad NDJSON code point"))?;
        Ok((ch, 4))
    }
}

fn parse_hex_quad(raw: &[u8], at: usize) -> io::Result<u16> {
    let digits = raw.get(at..at + 4).ok_or_else(|| invalid("truncated NDJSON \\u escape"))?;
    let mut value = 0u16;
    for &digit in digits {
        let nibble = match digit {
            b'0'..=b'9' => digit - b'0',
            b'a'..=b'f' => digit - b'a' + 10,
            b'A'..=b'F' => digit - b'A' + 10,
            _ => return Err(invalid("bad NDJSON \\u escape")),
        };
        value = (value << 4) | u16::from(nibble);
    }
    Ok(value)
}

fn field<'a>(fields: &'a [(String, JsonValue)], key: &str) -> Option<&'a JsonValue> {
    fields.iter().find(|(name, _)| name == key).map(|(_, value)| value)
}

fn field_str(fields: &[(String, JsonValue)], key: &str) -> Option<String> {
    match field(fields, key) {
        Some(JsonValue::Str(value)) => Some(value.clone()),
        _ => None,
    }
}

fn field_u64(fields: &[(String, JsonValue)], key: &str) -> Option<u64> {
    match field(fields, key) {
        Some(JsonValue::Num(value)) => Some(*value),
        _ => None,
    }
}

fn field_bool(fields: &[(String, JsonValue)], key: &str) -> Option<bool> {
    match field(fields, key) {
        Some(JsonValue::Bool(value)) => Some(*value),
        _ => None,
    }
}

/// Parse one NDJSON request object.
pub fn parse_ndjson_request(line: &str) -> io::Result<CcRequest> {
    let fields = JsonParser::new(line.trim()).parse_object()?;
    let id = field_u64(&fields, "id").unwrap_or(0);
    let op = field_str(&fields, "op").ok_or_else(|| invalid("NDJSON request is missing 'op'"))?;
    match op.as_str() {
        "ping" => Ok(CcRequest::Ping { id }),
        "exec" | "exec_bg" => {
            let cmd = field_str(&fields, "cmd")
                .or_else(|| field_str(&fields, "command"))
                .ok_or_else(|| invalid("NDJSON exec is missing 'cmd'"))?;
            let background = op == "exec_bg" || field_bool(&fields, "bg").unwrap_or(false);
            Ok(CcRequest::Exec { id, cmd, background })
        }
        "put" | "put_file" | "file_put" => {
            let path = field_str(&fields, "path")
                .ok_or_else(|| invalid("NDJSON put is missing 'path'"))?;
            let mode = field_u64(&fields, "mode").unwrap_or(0o755);
            let mode = u32::try_from(mode).map_err(|_| invalid("NDJSON put mode out of range"))?;
            let data = field_str(&fields, "data").unwrap_or_default().into_bytes();
            let allow_testbed_abs = field_bool(&fields, "abs").unwrap_or(false);
            Ok(CcRequest::FilePut { id, path, mode, data, allow_testbed_abs })
        }
        "get" | "get_file" | "file_get" => {
            let path = field_str(&fields, "path")
                .ok_or_else(|| invalid("NDJSON get is missing 'path'"))?;
            Ok(CcRequest::FileGet { id, path })
        }
        "kill" => {
            let pid =
                field_u64(&fields, "pid").ok_or_else(|| invalid("NDJSON kill is missing 'pid'"))?;
            let pid = u32::try_from(pid).map_err(|_| invalid("NDJSON kill pid out of range"))?;
            Ok(CcRequest::Kill { id, pid })
        }
        "status" => Ok(CcRequest::Status { id }),
        other => Err(invalid(format!("unknown NDJSON op '{other}'"))),
    }
}

fn read_u16(payload: &[u8], at: usize) -> io::Result<u16> {
    let bytes = payload.get(at..at + 2).ok_or_else(|| invalid("truncated 16-bit field"))?;
    Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn read_u32(payload: &[u8], at: usize) -> io::Result<u32> {
    let bytes = payload.get(at..at + 4).ok_or_else(|| invalid("truncated 32-bit field"))?;
    Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn unexpected_eof(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, message)
}
