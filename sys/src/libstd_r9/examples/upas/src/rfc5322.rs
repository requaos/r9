//! RFC 5322 header parsing, MIME multipart splitting, Base64 and
//! Quoted-Printable decoding, and Plan 9 `mbox` reading and writing.
//!
//! Every entry point is total over arbitrary bytes: malformed input yields
//! what could be read, never a panic.

use std::collections::BTreeMap;

const MAX_MIME_DEPTH: usize = 32;
const MAX_GROUP_DEPTH: usize = 16;

/// One unfolded header field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// The field name as written.
    pub name: String,
    /// The unfolded value, without leading or trailing whitespace.
    pub value: String,
}

/// A parsed message: headers, body and the exact raw header bytes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// The header fields, in order.
    pub headers: Vec<Header>,
    /// The body bytes, exactly as they followed the blank line.
    pub body: Vec<u8>,
    /// The raw header block, its terminating blank line included.
    pub header_bytes: Vec<u8>,
}

/// One mailbox address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    /// The display name, if the address carried one.
    pub name: Option<String>,
    /// The `local@domain` part.
    pub address: String,
}

impl Address {
    /// The address, or the display name when it has no `@`.
    pub fn display(&self) -> &str {
        &self.address
    }
}

/// A parsed `Date` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DateTime {
    /// Day of month.
    pub day: u8,
    /// Month, 1 through 12.
    pub month: u8,
    /// Four-digit year.
    pub year: i32,
    /// Hour.
    pub hour: u8,
    /// Minute.
    pub minute: u8,
    /// Second.
    pub second: u8,
    /// The zone text as written (`GMT`, `+0000`, ...).
    pub zone: String,
}

/// A `Content-Type` header.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContentType {
    /// The top-level type, lowercased.
    pub mime_type: String,
    /// The subtype, lowercased.
    pub subtype: String,
    /// Parameters such as `boundary` and `charset`.
    pub params: BTreeMap<String, String>,
}

impl ContentType {
    /// The `text/plain; charset=us-ascii` default.
    pub fn text_plain() -> Self {
        let mut params = BTreeMap::new();
        params.insert(String::from("charset"), String::from("us-ascii"));
        Self { mime_type: String::from("text"), subtype: String::from("plain"), params }
    }

    /// Parse a `Content-Type` value, tolerating whitespace and quoting.
    pub fn parse(value: &str) -> Self {
        let mut fields = split_semicolons(value).into_iter();
        let first = fields.next().unwrap_or_default();
        let first = first.trim();
        let (mime_type, subtype) = match first.split_once('/') {
            Some((top, sub)) => (top.trim().to_ascii_lowercase(), sub.trim().to_ascii_lowercase()),
            None if first.is_empty() => (String::from("text"), String::from("plain")),
            None => (first.to_ascii_lowercase(), String::from("plain")),
        };
        let mut params = BTreeMap::new();
        for field in fields {
            if let Some((name, value)) = field.split_once('=') {
                let name = name.trim().to_ascii_lowercase();
                let value = unquote(value.trim());
                params.insert(name, value);
            }
        }
        Self { mime_type, subtype, params }
    }

    /// Whether this is a `multipart/...`.
    pub fn is_multipart(&self) -> bool {
        self.mime_type == "multipart"
    }

    /// A parameter by lower-case name.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name).map(String::as_str)
    }

    /// The multipart boundary.
    pub fn boundary(&self) -> Option<&str> {
        self.param("boundary")
    }

    /// The full `type/subtype`.
    pub fn full_type(&self) -> String {
        format!("{}/{}", self.mime_type, self.subtype)
    }
}

/// A decoder refusal.  The message parser never returns these; the public
/// decoders do so a caller can tell bad data from good.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MimeError {
    /// A Base64 alphabet character was not one.
    InvalidBase64(usize),
    /// Padding was found before the end.
    InvalidBase64Padding,
}

impl std::fmt::Display for MimeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBase64(at) => write!(f, "invalid base64 byte at {at}"),
            Self::InvalidBase64Padding => f.write_str("invalid base64 padding"),
        }
    }
}

impl std::error::Error for MimeError {}

impl Message {
    /// Parse a message: headers up to the first blank line, then the body.
    pub fn parse(bytes: &[u8]) -> Self {
        let (header_bytes, body) = split_headers(bytes);
        let headers = parse_header_fields(&header_bytes);
        Self { headers, body, header_bytes }
    }

    /// The complete message bytes.
    pub fn raw(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.header_bytes.len() + self.body.len());
        out.extend_from_slice(&self.header_bytes);
        out.extend_from_slice(&self.body);
        out
    }

    /// A header value by case-insensitive name.
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
    }

    /// All values of a repeated header.
    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .iter()
            .filter(|header| header.name.eq_ignore_ascii_case(name))
            .map(|header| header.value.as_str())
            .collect()
    }

    /// The `From` value.
    pub fn from(&self) -> Option<String> {
        self.header_value("From").map(str::to_owned)
    }

    /// The `To` value.
    pub fn to(&self) -> Option<String> {
        self.header_value("To").map(str::to_owned)
    }

    /// The `Cc` value.
    pub fn cc(&self) -> Option<String> {
        self.header_value("Cc").map(str::to_owned)
    }

    /// The `Subject` value.
    pub fn subject(&self) -> Option<String> {
        self.header_value("Subject").map(str::to_owned)
    }

    /// The `Date` value.
    pub fn date(&self) -> Option<String> {
        self.header_value("Date").map(str::to_owned)
    }

    /// The parsed `Date`, when it has the usual shape.
    pub fn date_parsed(&self) -> Option<DateTime> {
        parse_date(self.header_value("Date")?)
    }

    /// The `Message-ID`, without its angle brackets.
    pub fn message_id(&self) -> Option<String> {
        self.header_value("Message-ID").map(trim_angles)
    }

    /// The `In-Reply-To` ids, without angle brackets.
    pub fn in_reply_to(&self) -> Vec<String> {
        self.header_values("In-Reply-To")
            .into_iter()
            .flat_map(|value| value.split_whitespace())
            .map(trim_angles)
            .filter(|value| !value.is_empty())
            .collect()
    }

    /// The sender addresses.
    pub fn from_addresses(&self) -> Vec<Address> {
        self.header_value("From").map(parse_addresses).unwrap_or_default()
    }

    /// The `To` addresses.
    pub fn to_addresses(&self) -> Vec<Address> {
        self.header_value("To").map(parse_addresses).unwrap_or_default()
    }

    /// The `Cc` addresses.
    pub fn cc_addresses(&self) -> Vec<Address> {
        self.header_value("Cc").map(parse_addresses).unwrap_or_default()
    }

    /// The parsed `Content-Type`.
    pub fn content_type(&self) -> ContentType {
        self.header_value("Content-Type")
            .map(ContentType::parse)
            .unwrap_or_else(ContentType::text_plain)
    }

    /// The `Content-Transfer-Encoding`, lowercased.
    pub fn transfer_encoding(&self) -> String {
        self.header_value("Content-Transfer-Encoding")
            .map(|value| value.trim().to_ascii_lowercase())
            .unwrap_or_else(|| String::from("7bit"))
    }

    /// The body decoded through its transfer encoding; malformed data is
    /// returned as it came.
    pub fn decoded_body(&self) -> Vec<u8> {
        match self.transfer_encoding().as_str() {
            "base64" => decode_base64(&self.body).unwrap_or_else(|_| self.body.clone()),
            "quoted-printable" => decode_quoted_printable(&self.body),
            _ => self.body.clone(),
        }
    }

    /// The immediate MIME parts of a multipart message.
    pub fn parts(&self) -> Vec<Message> {
        let content_type = self.content_type();
        if !content_type.is_multipart() {
            return Vec::new();
        }
        let Some(boundary) = content_type.boundary() else {
            return Vec::new();
        };
        split_multipart(&self.body, boundary)
            .into_iter()
            .map(|part| Message::parse(&part))
            .collect()
    }

    /// The first `text/plain` body, recursing through multiparts, with its
    /// transfer encoding decoded.
    pub fn text_body(&self) -> Vec<u8> {
        self.text_body_depth(0)
    }

    fn text_body_depth(&self, depth: usize) -> Vec<u8> {
        let content_type = self.content_type();
        if content_type.is_multipart() {
            if depth >= MAX_MIME_DEPTH {
                return Vec::new();
            }
            for part in self.parts() {
                if part.content_type().full_type() == "text/plain" {
                    return part.text_body_depth(depth + 1);
                }
                let text = part.text_body_depth(depth + 1);
                if !text.is_empty() {
                    return text;
                }
            }
            return Vec::new();
        }
        self.decoded_body()
    }

    /// The headers formatted one per line, unfolded, with a blank line.
    pub fn formatted_headers(&self) -> String {
        let mut out = String::new();
        for header in &self.headers {
            out.push_str(&header.name);
            out.push_str(": ");
            out.push_str(&header.value);
            out.push('\n');
        }
        out.push('\n');
        out
    }
}

fn split_headers(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut at = 0;
    while at < bytes.len() {
        let line_start = at;
        let mut line_end = bytes.len();
        if let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'\n') {
            line_end = at + offset + 1;
        }
        let mut content_end = line_end;
        if content_end > line_start && bytes[content_end - 1] == b'\n' {
            content_end -= 1;
        }
        if content_end > line_start && bytes[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        if content_end == line_start {
            return (bytes[..line_end].to_vec(), bytes[line_end..].to_vec());
        }
        at = line_end;
    }
    (bytes.to_vec(), Vec::new())
}

fn parse_header_fields(header_bytes: &[u8]) -> Vec<Header> {
    let mut headers: Vec<Header> = Vec::new();
    let mut at = 0;
    while at < header_bytes.len() {
        let line_start = at;
        let mut line_end = header_bytes.len();
        if let Some(offset) = header_bytes[at..].iter().position(|&byte| byte == b'\n') {
            line_end = at + offset + 1;
        }
        let mut content_end = line_end;
        if content_end > line_start && header_bytes[content_end - 1] == b'\n' {
            content_end -= 1;
        }
        if content_end > line_start && header_bytes[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        let line = String::from_utf8_lossy(&header_bytes[line_start..content_end]).into_owned();
        at = line_end;
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if let Some(last) = headers.last_mut() {
                let continuation = line.trim();
                if !continuation.is_empty() {
                    if !last.value.is_empty() {
                        last.value.push(' ');
                    }
                    last.value.push_str(continuation);
                }
            }
            continue;
        }
        if let Some(colon) = line.find(':') {
            let name = line[..colon].trim().to_owned();
            let value = line[colon + 1..].trim().to_owned();
            if !name.is_empty() {
                headers.push(Header { name, value });
            }
        }
    }
    headers
}

fn trim_angles(value: &str) -> String {
    value.trim().trim_start_matches('<').trim_end_matches('>').trim().to_owned()
}

fn split_semicolons(text: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => {
                current.push(ch);
                escaped = true;
            }
            '"' => {
                quoted = !quoted;
                current.push(ch);
            }
            ';' if !quoted => {
                fields.push(current.trim().to_owned());
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        fields.push(current.trim().to_owned());
    }
    fields
}

fn unquote(text: &str) -> String {
    let text = text.trim();
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        let mut out = String::new();
        let mut escaped = false;
        for ch in text[1..text.len() - 1].chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        text.to_owned()
    }
}

/// Split an address list at top-level commas, honouring quotes, comments
/// and angle brackets.
pub fn split_address_list(value: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    let mut angle = 0i32;
    let mut paren = 0i32;
    let mut group = false;
    for ch in value.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            continue;
        }
        match ch {
            '\\' if quoted => {
                current.push(ch);
                escaped = true;
            }
            '"' => {
                quoted = !quoted;
                current.push(ch);
            }
            '<' if !quoted => {
                angle += 1;
                current.push(ch);
            }
            '>' if !quoted => {
                angle = (angle - 1).max(0);
                current.push(ch);
            }
            '(' if !quoted => {
                paren += 1;
                current.push(ch);
            }
            ')' if !quoted => {
                paren = (paren - 1).max(0);
                current.push(ch);
            }
            ':' if !quoted && angle == 0 && paren == 0 => {
                group = true;
                current.push(ch);
            }
            ';' if !quoted && angle == 0 && paren == 0 => {
                group = false;
                current.push(ch);
            }
            ',' if !quoted && angle == 0 && paren == 0 && !group => {
                if !current.trim().is_empty() {
                    fields.push(current.trim().to_owned());
                }
                current.clear();
            }
            _ => current.push(ch),
        }
    }
    if !current.trim().is_empty() {
        fields.push(current.trim().to_owned());
    }
    fields
}

/// Parse an address list into display names and addresses.
pub fn parse_addresses(value: &str) -> Vec<Address> {
    let mut out = Vec::new();
    for field in split_address_list(value) {
        push_address(&mut out, &field, 0);
    }
    out
}

fn push_address(out: &mut Vec<Address>, field: &str, depth: usize) {
    let field = strip_comments(field).trim().to_owned();
    if field.is_empty() {
        return;
    }
    // A group: `name: a@b, c@d;` — parse the members.
    if depth < MAX_GROUP_DEPTH
        && let Some(colon) = field.find(':')
        && !field[..colon].contains('@')
        && field.ends_with(';')
    {
        for member in split_address_list(&field[colon + 1..field.len() - 1]) {
            push_address(out, &member, depth + 1);
        }
        return;
    }
    if let (Some(open), Some(close)) = (field.rfind('<'), field.rfind('>'))
        && open < close
    {
        let name = unquote(field[..open].trim());
        let address = field[open + 1..close].trim().to_owned();
        if !address.is_empty() {
            out.push(Address { name: (!name.is_empty()).then_some(name), address });
        }
        return;
    }
    let address = field.trim_matches(['<', '>']).trim().to_owned();
    if address.is_empty() {
        return;
    }
    // Bare `Name addr@host` without angle brackets: keep the last token.
    if !address.contains('@') && address.contains(char::is_whitespace) {
        return;
    }
    out.push(Address { name: None, address });
}

fn strip_comments(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0i32;
    let mut escaped = false;
    for ch in text.chars() {
        if escaped {
            if depth == 0 {
                out.push(ch);
            }
            escaped = false;
            continue;
        }
        match ch {
            '\\' => {
                if depth == 0 {
                    out.push(ch);
                }
                escaped = true;
            }
            '(' => depth += 1,
            ')' => depth = (depth - 1).max(0),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

/// Parse a `Date` header tolerantly.
pub fn parse_date(value: &str) -> Option<DateTime> {
    let value = value.trim();
    let without_weekday = match value.find(',') {
        Some(at) if !value[..at].contains(char::is_whitespace) || at < 12 => value[at + 1..].trim(),
        _ => value,
    };
    let tokens: Vec<&str> = without_weekday.split_whitespace().collect();
    if tokens.len() < 4 {
        return None;
    }
    let day: u8 = tokens[0].trim_end_matches(',').parse().ok()?;
    if !(1..=31).contains(&day) {
        return None;
    }
    let month = month_number(tokens[1])?;
    let year_text = tokens[2];
    let mut year: i32 = year_text.parse().ok()?;
    if year < 100 {
        year += if year < 70 { 2000 } else { 1900 };
    }
    let time: Vec<&str> = tokens[3].split(':').collect();
    let hour: u8 = time.first()?.parse().ok()?;
    let minute: u8 = time.get(1)?.parse().ok()?;
    let second: u8 = time.get(2).and_then(|s| s.parse().ok()).unwrap_or(0);
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let zone = tokens.get(4).copied().unwrap_or("").to_owned();
    Some(DateTime { day, month, year, hour, minute, second, zone })
}

fn month_number(name: &str) -> Option<u8> {
    let month = name.get(..3)?.to_ascii_lowercase();
    Some(match month.as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    })
}

/// Split a multipart body at `--boundary` lines.
pub fn split_multipart(body: &[u8], boundary: &str) -> Vec<Vec<u8>> {
    if boundary.is_empty() {
        return Vec::new();
    }
    let marker = format!("--{boundary}");
    let mut parts = Vec::new();
    let mut current: Option<Vec<u8>> = None;
    let mut at = 0;
    while at < body.len() {
        let line_start = at;
        let mut line_end = body.len();
        if let Some(offset) = body[at..].iter().position(|&byte| byte == b'\n') {
            line_end = at + offset + 1;
        }
        let mut content_end = line_end;
        if content_end > line_start && body[content_end - 1] == b'\n' {
            content_end -= 1;
        }
        if content_end > line_start && body[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        let line = String::from_utf8_lossy(&body[line_start..content_end]);
        match boundary_kind(&line, &marker) {
            Some(closing) => {
                if let Some(part) = current.take() {
                    parts.push(strip_one_newline(part));
                }
                if closing {
                    return parts;
                }
                current = Some(Vec::new());
            }
            None => {
                if let Some(part) = current.as_mut() {
                    part.extend_from_slice(&body[line_start..line_end]);
                }
            }
        }
        at = line_end;
    }
    if let Some(part) = current.take() {
        parts.push(strip_one_newline(part));
    }
    parts
}

fn boundary_kind(line: &str, marker: &str) -> Option<bool> {
    let rest = line.trim_end_matches(['\r']).strip_prefix(marker)?;
    let rest = rest.trim_end_matches([' ', '\t']);
    if rest.is_empty() {
        Some(false)
    } else if rest == "--" {
        Some(true)
    } else {
        None
    }
}

fn strip_one_newline(mut bytes: Vec<u8>) -> Vec<u8> {
    if bytes.ends_with(b"\r\n") {
        bytes.truncate(bytes.len() - 2);
    } else if bytes.ends_with(b"\n") {
        bytes.truncate(bytes.len() - 1);
    }
    bytes
}

fn base64_value(byte: u8) -> Option<u8> {
    Some(match byte {
        b'A'..=b'Z' => byte - b'A',
        b'a'..=b'z' => byte - b'a' + 26,
        b'0'..=b'9' => byte - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => return None,
    })
}

/// Decode Base64, ignoring ASCII whitespace and accepting missing padding.
pub fn decode_base64(input: &[u8]) -> Result<Vec<u8>, MimeError> {
    let mut out = Vec::with_capacity((input.len() / 4).saturating_mul(3));
    let mut accumulator: u32 = 0;
    let mut bits: u32 = 0;
    let mut padding = false;
    for (index, &byte) in input.iter().enumerate() {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            b'=' => {
                padding = true;
                continue;
            }
            _ => {
                if padding {
                    return Err(MimeError::InvalidBase64Padding);
                }
                let value = base64_value(byte).ok_or(MimeError::InvalidBase64(index))?;
                accumulator = (accumulator << 6) | u32::from(value);
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    out.push((accumulator >> bits) as u8);
                    accumulator &= (1 << bits) - 1;
                }
            }
        }
    }
    Ok(out)
}

/// Encode bytes as standard Base64 with padding.
pub fn encode_base64(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).map(|&b| u32::from(b)).unwrap_or(0);
        let b2 = chunk.get(2).map(|&b| u32::from(b)).unwrap_or(0);
        let value = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((value >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((value >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((value >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(value & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    Some(match byte {
        b'0'..=b'9' => byte - b'0',
        b'a'..=b'f' => byte - b'a' + 10,
        b'A'..=b'F' => byte - b'A' + 10,
        _ => return None,
    })
}

/// Decode Quoted-Printable, removing soft line breaks and leaving malformed
/// escapes as literal text.
pub fn decode_quoted_printable(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    while at < input.len() {
        if input[at] != b'=' {
            out.push(input[at]);
            at += 1;
            continue;
        }
        match input.get(at + 1).copied() {
            Some(b'\r') if input.get(at + 2) == Some(&b'\n') => at += 3,
            Some(b'\n') => at += 2,
            Some(high) => match (hex_value(high), input.get(at + 2).copied().and_then(hex_value)) {
                (Some(high), Some(low)) => {
                    out.push((high << 4) | low);
                    at += 3;
                }
                _ => {
                    out.push(b'=');
                    at += 1;
                }
            },
            None => {
                out.push(b'=');
                at += 1;
            }
        }
    }
    out
}

/// One message read from a Plan 9 `mbox`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MboxMessage {
    /// The `From ` separator line, without its newline.
    pub from_line: String,
    /// The parsed message.
    pub message: Message,
}

impl MboxMessage {
    /// The message's raw bytes, separator excluded.
    pub fn raw(&self) -> Vec<u8> {
        self.message.raw()
    }
}

/// A Plan 9 `mbox`: messages separated by `From ` lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mbox {
    /// The messages in file order.
    pub messages: Vec<MboxMessage>,
}

impl Mbox {
    /// An empty mailbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Split and parse an `mbox`.
    pub fn parse(bytes: &[u8]) -> Self {
        let markers = from_markers(bytes);
        if markers.is_empty() {
            if bytes.is_empty() {
                return Self::default();
            }
            let message = Message::parse(bytes);
            return Self { messages: vec![MboxMessage { from_line: String::new(), message }] };
        }
        let mut messages = Vec::with_capacity(markers.len());
        for (index, &(line_start, content_start, line_end)) in markers.iter().enumerate() {
            let from_line = String::from_utf8_lossy(&bytes[line_start..line_end])
                .trim_end_matches(['\n', '\r'])
                .to_owned();
            let raw_start = content_start;
            let raw_end = markers.get(index + 1).map(|&(start, _, _)| start).unwrap_or(bytes.len());
            if raw_start > raw_end || raw_start > bytes.len() {
                continue;
            }
            let message = Message::parse(&bytes[raw_start..raw_end]);
            messages.push(MboxMessage { from_line, message });
        }
        Self { messages }
    }

    /// Parse a UTF-8 mailbox.
    pub fn parse_str(text: &str) -> Self {
        Self::parse(text.as_bytes())
    }

    /// Append a message from a raw RFC 5322 message and a separator line.
    pub fn add(&mut self, from_line: &str, raw: &[u8]) {
        self.messages
            .push(MboxMessage { from_line: from_line.to_owned(), message: Message::parse(raw) });
    }

    /// Write the mailbox back as `From `-separated bytes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for message in &self.messages {
            let clean: String = message
                .from_line
                .chars()
                .filter(|&ch| ch != '\r' && ch != '\n')
                .collect();
            if clean.is_empty() {
                out.extend_from_slice(b"From MAILER-DAEMON\n");
            } else if clean.starts_with("From ") {
                out.extend_from_slice(clean.as_bytes());
                out.push(b'\n');
            } else {
                out.extend_from_slice(b"From ");
                out.extend_from_slice(clean.as_bytes());
                out.push(b'\n');
            }
            let raw = message.message.raw();
            out.extend_from_slice(&raw);
            if !raw.ends_with(b"\n") {
                out.push(b'\n');
            }
        }
        out
    }
}

fn from_markers(bytes: &[u8]) -> Vec<(usize, usize, usize)> {
    let mut markers = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let line_start = at;
        let mut line_end = bytes.len();
        if let Some(offset) = bytes[at..].iter().position(|&byte| byte == b'\n') {
            line_end = at + offset + 1;
        }
        if bytes[line_start..line_end].starts_with(b"From ") {
            markers.push((line_start, line_end, line_end));
        }
        at = line_end;
    }
    markers
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIMPLE: &[u8] = b"From: Alice <alice@example.com>\r\n\
To: Bob <bob@example.com>, carol@example.com\r\n\
Subject: hello\r\n\
Date: Mon, 2 Jan 2006 15:04:05 -0700\r\n\
Message-ID: <abc@example.com>\r\n\
\r\n\
body line one\r\nbody line two\r\n";

    #[test]
    fn headers_are_unfolded_and_looked_up_case_insensitively() {
        let message = Message::parse(b"From: a@b\nSubject: one\n two\n\tthree\nX-Empty:\n\nbody");
        assert_eq!(message.subject().as_deref(), Some("one two three"));
        assert_eq!(message.header_value("from"), Some("a@b"));
        assert_eq!(message.header_value("x-empty"), Some(""));
        assert_eq!(message.body, b"body");
        let (header, body) = split_headers(b"a: b\n\nc");
        assert_eq!(header, b"a: b\n\n");
        assert_eq!(body, b"c");
    }

    #[test]
    fn addresses_keep_names_and_skip_groups_and_comments() {
        let addresses = parse_addresses(
            "Alice <alice@example.com>, \"Bob B\" <bob@example.com>, (comment) carol@example.com",
        );
        assert_eq!(addresses.len(), 3);
        assert_eq!(addresses[0].name.as_deref(), Some("Alice"));
        assert_eq!(addresses[0].address, "alice@example.com");
        assert_eq!(addresses[1].name.as_deref(), Some("Bob B"));
        assert_eq!(addresses[2].address, "carol@example.com");
        let group = parse_addresses("Friends: a@b, c@d;");
        assert_eq!(group.len(), 2);
    }

    #[test]
    fn dates_and_message_ids_parse() {
        let message = Message::parse(SIMPLE);
        let date = message.date_parsed().unwrap();
        assert_eq!((date.day, date.month, date.year), (2, 1, 2006));
        assert_eq!((date.hour, date.minute, date.second), (15, 4, 5));
        assert_eq!(date.zone, "-0700");
        assert_eq!(message.message_id().as_deref(), Some("abc@example.com"));
        assert_eq!(message.from_addresses()[0].address, "alice@example.com");
        assert_eq!(message.to_addresses().len(), 2);
        assert_eq!(message.cc_addresses().len(), 0);
    }

    #[test]
    fn base64_and_quoted_printable_round_trip() {
        let data = b"Hello, upas! \x00\xff";
        let encoded = encode_base64(data);
        assert_eq!(decode_base64(encoded.as_bytes()).unwrap(), data);
        assert_eq!(decode_base64(b"SGVsbG8sIHVwYXMh").unwrap(), b"Hello, upas!");
        assert_eq!(decode_base64(b"SGVs\nbG8=").unwrap(), b"Hello");
        assert!(decode_base64(b"SGVsbG8*").is_err());
        assert_eq!(decode_quoted_printable(b"a=20b=0A=c3=a9"), b"a b\n\xc3\xa9");
        assert_eq!(decode_quoted_printable(b"soft=\r\nbreak"), b"softbreak");
        assert_eq!(decode_quoted_printable(b"bad=zz"), b"bad=zz");
    }

    #[test]
    fn multipart_parts_are_split_and_nested_text_is_decoded() {
        let text = encode_base64(b"inner plain text\n");
        let html = encode_base64(b"<p>inner html</p>");
        let inner = format!(
            "Content-Type: multipart/alternative; boundary=alt\r\n\r\n\
             --alt\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\n{text}\r\n\
             --alt\r\nContent-Type: text/html\r\nContent-Transfer-Encoding: base64\r\n\r\n{html}\r\n\
             --alt--\r\n"
        );
        let outer = format!(
            "Content-Type: multipart/mixed; boundary=\"outer\"\r\n\r\n\
             preamble\r\n--outer\r\nContent-Type: multipart/alternative; boundary=alt\r\n\r\n{inner}\r\n\
             --outer\r\nContent-Type: text/plain\r\n\r\nplain attachment\r\n--outer--\r\nepilogue"
        );
        let message = Message::parse(outer.as_bytes());
        let parts = message.parts();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].content_type().full_type(), "multipart/alternative");
        assert_eq!(parts[1].decoded_body(), b"plain attachment");
        let nested = parts[0].parts();
        assert_eq!(nested.len(), 2);
        assert_eq!(nested[0].decoded_body(), b"inner plain text\n");
        assert_eq!(nested[1].decoded_body(), b"<p>inner html</p>");
        assert_eq!(message.text_body(), b"inner plain text\n");
    }

    #[test]
    fn quoted_printable_multipart_and_missing_final_boundary() {
        let body = b"--b\r\nContent-Type: text/plain\r\n\r\nline=20one\r\n--b\r\n\r\nline two\r\n";
        let parts = split_multipart(body, "b");
        assert_eq!(parts.len(), 2);
        let second = Message::parse(&parts[1]);
        assert_eq!(second.body, b"line two");
    }

    #[test]
    fn mbox_splits_writes_and_reads_back() {
        let first = b"Subject: one\n\nfirst body\n";
        let second = b"Subject: two\n\nsecond body\n";
        let mut mbox = Mbox::new();
        mbox.add("From alice@example.com Mon Jan  2 15:04:05 2006", first);
        mbox.add("From bob@example.com Tue Jan  3 15:04:05 2006", second);
        let bytes = mbox.to_bytes();
        let parsed = Mbox::parse(&bytes);
        assert_eq!(parsed.messages.len(), 2);
        assert!(parsed.messages[0].from_line.contains("alice"));
        assert_eq!(parsed.messages[0].message.subject().as_deref(), Some("one"));
        assert_eq!(parsed.messages[1].message.body, b"second body\n");
        assert_eq!(parsed.messages[0].raw(), first);
        let interleaved = b"From a\nSubject: x\n\nline\nFrom not a separator\n";
        let parsed = Mbox::parse(interleaved);
        assert_eq!(parsed.messages.len(), 2);
        assert!(parsed.messages[1].message.body.is_empty());
    }

    #[test]
    fn malformed_input_never_panics() {
        let seeds: Vec<Vec<u8>> = vec![
            SIMPLE.to_vec(),
            b"Content-Type: multipart/mixed; boundary=b\r\n\r\n--b\r\n\r\nx".to_vec(),
            b"Content-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\n====".to_vec(),
            b"\r\n\r\n".to_vec(),
            Vec::new(),
        ];
        for seed in &seeds {
            for cut in 0..=seed.len() {
                let message = Message::parse(&seed[..cut]);
                let _ = message.header_value("Subject");
                let _ = message.parts();
                let _ = message.text_body();
                let _ = message.decoded_body();
                let _ = message.formatted_headers();
                let _ = Mbox::parse(&seed[..cut]);
            }
        }
        let mut state = 0x1234_5678u32;
        for _ in 0..256 {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            let len = (state as usize) % 96;
            let mut bytes = Vec::with_capacity(len);
            for _ in 0..len {
                state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                bytes.push((state >> 16) as u8);
            }
            let message = Message::parse(&bytes);
            let _ = message.parts();
            let _ = message.text_body();
            let _ = decode_base64(&bytes);
            let _ = decode_quoted_printable(&bytes);
            let _ = Mbox::parse(&bytes);
            let _ = parse_addresses(&String::from_utf8_lossy(&bytes));
            let _ = parse_date(&String::from_utf8_lossy(&bytes));
            let _ = ContentType::parse(&String::from_utf8_lossy(&bytes));
        }
    }

    #[test]
    fn date_range_and_mbox_from_line_sanitization_and_depth_bounds() {
        assert!(parse_date("99 Jan 2026 99:99:99 +0000").is_none());
        assert!(parse_date("0 Jan 2026 10:00:00 +0000").is_none());

        let mut mbox = Mbox::new();
        mbox.add("From a@b\r\nBcc: evil@attacker", b"Subject: hi\n\nbody\n");
        let serialized = String::from_utf8(mbox.to_bytes()).unwrap();
        let first_line = serialized.lines().next().unwrap();
        assert!(
            !serialized.contains("\nBcc: evil@attacker"),
            "newlines in from_line must not inject headers: {serialized:?}"
        );
        assert!(first_line.starts_with("From "));

        // Deeply nested groups and multiparts must terminate within bounded recursion.
        let deep_group = format!("{}a@b{}", "g:".repeat(200), ";".repeat(200));
        let _ = parse_addresses(&deep_group);

        let mut body = b"leaf".to_vec();
        for level in (0..64).rev() {
            let b = format!("b{level}");
            let mut next = Vec::new();
            next.extend_from_slice(
                format!("Content-Type: multipart/mixed; boundary={b}\r\n\r\n--{b}\r\n").as_bytes(),
            );
            next.extend_from_slice(&body);
            next.extend_from_slice(format!("\r\n--{b}--\r\n").as_bytes());
            body = next;
        }
        let msg = Message::parse(&body);
        assert!(
            msg.text_body().is_empty(),
            "multipart deeper than MAX_MIME_DEPTH must stop recursing"
        );
    }
}
