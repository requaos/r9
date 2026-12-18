//! Pure HTTP/1.1 request and response codec, plus the loopback transport.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use crate::url::Url;

pub const MAX_HEADER_LINE: usize = 8192;
pub const MAX_HEADERS: usize = 128;
pub const MAX_HEAD_BYTES: usize = 64 * 1024;
pub const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Head,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Head => "HEAD",
        }
    }

    pub fn parse(text: &str) -> Result<Method, String> {
        match text.trim().to_ascii_uppercase().as_str() {
            "GET" => Ok(Method::Get),
            "POST" => Ok(Method::Post),
            "HEAD" => Ok(Method::Head),
            other => Err(format!("request: unsupported method {other:?}")),
        }
    }
}

#[derive(Clone, Debug)]
pub struct FetchRequest {
    pub method: Method,
    pub url: Url,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub user_agent: String,
    pub timeout_ms: u64,
}

#[derive(Clone, Debug)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug)]
pub struct ResponseHead {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
}

/// Reject CRLF and out-of-bounds header values.
pub fn validate_header_value(value: &str) -> Result<(), String> {
    if value.len() > MAX_HEADER_LINE {
        return Err(format!("header: value longer than {MAX_HEADER_LINE} bytes"));
    }
    if value.contains('\r') || value.contains('\n') {
        return Err("header: value contains CRLF".into());
    }
    for byte in value.bytes() {
        if (byte < 0x20 && byte != b'\t') || byte == 0x7f {
            return Err("header: invalid control character".into());
        }
    }
    Ok(())
}

/// Reject anything but an RFC 7230 token as a header name.
pub fn validate_header_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 256 {
        return Err("header: invalid name length".into());
    }
    if name.contains('\r') || name.contains('\n') {
        return Err("header: name contains CRLF".into());
    }
    let token = |b: u8| {
        b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'*'
                    | b'+'
                    | b'-'
                    | b'.'
                    | b'^'
                    | b'_'
                    | b'`'
                    | b'|'
                    | b'~'
            )
    };
    if !name.bytes().all(token) {
        return Err(format!("header: invalid name {name:?}"));
    }
    Ok(())
}

/// Encode one HTTP/1.1 request, rejecting CRLF injection and reserved headers.
pub fn encode_request(request: &FetchRequest) -> Result<Vec<u8>, String> {
    validate_header_value(&request.user_agent)?;
    let mut out = Vec::new();
    out.extend_from_slice(
        format!("{} {} HTTP/1.1\r\n", request.method.as_str(), request.url.request_target()).as_bytes(),
    );
    out.extend_from_slice(format!("Host: {}\r\n", request.url.host_header()).as_bytes());
    out.extend_from_slice(format!("User-Agent: {}\r\n", request.user_agent).as_bytes());
    out.extend_from_slice(b"Connection: close\r\n");
    let mut has_content_type = false;
    for (name, value) in &request.headers {
        validate_header_name(name)?;
        validate_header_value(value)?;
        if name.eq_ignore_ascii_case("host")
            || name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("connection")
            || name.eq_ignore_ascii_case("transfer-encoding")
        {
            return Err(format!("header: reserved name {name:?}"));
        }
        if name.eq_ignore_ascii_case("content-type") {
            has_content_type = true;
        }
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    let _ = has_content_type;
    if request.method == Method::Post {
        out.extend_from_slice(format!("Content-Length: {}\r\n", request.body.len()).as_bytes());
    } else if !request.body.is_empty() {
        return Err("request: body not allowed for GET/HEAD".into());
    }
    out.extend_from_slice(b"\r\n");
    if request.method == Method::Post {
        out.extend_from_slice(&request.body);
    }
    Ok(out)
}

/// Decode a full HTTP/1.1 chunked body, returning the bytes and how many
/// input bytes they occupied.
pub fn decode_chunked(input: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut out = Vec::new();
    let mut at = 0usize;
    loop {
        let line_end = find_crlf(&input[at..]).ok_or_else(|| "chunked: truncated size line".to_string())?;
        let line = std::str::from_utf8(&input[at..at + line_end])
            .map_err(|_| "chunked: non-UTF-8 size line".to_string())?;
        let size_text = line.split(';').next().unwrap_or("").trim();
        if size_text.is_empty() {
            return Err("chunked: empty chunk size".into());
        }
        let size = usize::from_str_radix(size_text, 16)
            .map_err(|_| format!("chunked: bad chunk size {size_text:?}"))?;
        at += line_end + 2;
        if size == 0 {
            loop {
                let trailer_end =
                    find_crlf(&input[at..]).ok_or_else(|| "chunked: truncated trailer".to_string())?;
                at += trailer_end + 2;
                if trailer_end == 0 {
                    return Ok((out, at));
                }
            }
        }
        if size > MAX_BODY_BYTES || out.len().saturating_add(size) > MAX_BODY_BYTES {
            return Err("chunked: body too large".into());
        }
        let data_end = at.checked_add(size).ok_or_else(|| "chunked: overflow".to_string())?;
        if input.len() < data_end + 2 {
            return Err("chunked: truncated chunk".into());
        }
        if &input[data_end..data_end + 2] != b"\r\n" {
            return Err("chunked: missing CRLF after chunk".into());
        }
        out.extend_from_slice(&input[at..data_end]);
        at = data_end + 2;
    }
}

/// Parse a response head from the start of `bytes`, returning the head and
/// the byte offset just past its blank line.
pub fn parse_response_head(bytes: &[u8]) -> Result<(ResponseHead, usize), String> {
    let head_end = find_double_crlf(bytes).ok_or_else(|| "response: incomplete head".to_string())?;
    if head_end + 4 > MAX_HEAD_BYTES {
        return Err("response: head too large".into());
    }
    let head_text = std::str::from_utf8(&bytes[..head_end])
        .map_err(|_| "response: head is not UTF-8".to_string())?;
    let mut lines = head_text.split("\r\n");
    let status_line = lines.next().ok_or_else(|| "response: empty head".to_string())?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if version != "HTTP/1.1" && version != "HTTP/1.0" {
        return Err(format!("response: bad version {version:?}"));
    }
    let code_text = parts.next().ok_or_else(|| "response: missing status".to_string())?;
    if code_text.len() != 3 || !code_text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("response: bad status {code_text:?}"));
    }
    let status: u16 = code_text.parse().map_err(|_| "response: bad status".to_string())?;
    let reason = parts.next().unwrap_or("").to_string();
    validate_header_value(&reason)?;
    let mut headers = Vec::new();
    let mut content_length: Option<u64> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            return Err("response: folded header rejected".into());
        }
        if line.len() > MAX_HEADER_LINE {
            return Err("response: header line too long".into());
        }
        let (name, value) = line.split_once(':').ok_or_else(|| "response: bad header line".to_string())?;
        validate_header_name(name)?;
        let value = value.trim();
        validate_header_value(value)?;
        if name.eq_ignore_ascii_case("content-length") {
            let parsed: u64 =
                value.parse().map_err(|_| format!("response: bad content-length {value:?}"))?;
            if parsed > MAX_BODY_BYTES as u64 {
                return Err("response: content-length too large".into());
            }
            if let Some(previous) = content_length {
                if previous != parsed {
                    return Err("response: conflicting content-length".into());
                }
            }
            content_length = Some(parsed);
        }
        headers.push((name.to_string(), value.to_string()));
        if headers.len() > MAX_HEADERS {
            return Err("response: too many headers".into());
        }
    }
    Ok((ResponseHead { status, reason, headers }, head_end + 4))
}

fn find_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|window| window == b"\r\n")
}

fn find_double_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|window| window == b"\r\n\r\n")
}

/// One HTTP request over a fresh `TcpStream`.
pub fn fetch_single(request: &FetchRequest) -> Result<Response, String> {
    if request.url.scheme == "https" {
        return Err("webfs: tls not configured".into());
    }
    if request.url.scheme != "http" {
        return Err(format!("webfs: unsupported scheme {}", request.url.scheme));
    }
    let encoded = encode_request(request)?;
    let host = request.url.host.as_str();
    let port = request.url.port_or_default();
    let mut stream =
        TcpStream::connect((host, port)).map_err(|e| format!("webfs: connect {host}:{port}: {e}"))?;
    if request.timeout_ms > 0 {
        let duration = Duration::from_millis(request.timeout_ms);
        stream
            .set_read_timeout(Some(duration))
            .map_err(|e| format!("webfs: timeout: {e}"))?;
        stream
            .set_write_timeout(Some(duration))
            .map_err(|e| format!("webfs: timeout: {e}"))?;
    }
    stream.write_all(&encoded).map_err(|e| format!("webfs: write: {e}"))?;
    stream.flush().map_err(|e| format!("webfs: flush: {e}"))?;
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_len = loop {
        if let Some(position) = find_double_crlf(&buffer) {
            break position + 4;
        }
        if buffer.len() > MAX_HEAD_BYTES {
            return Err("response: head too large".into());
        }
        let n = stream.read(&mut chunk).map_err(|e| format!("webfs: read: {e}"))?;
        if n == 0 {
            return Err("response: connection closed before head".into());
        }
        buffer.extend_from_slice(&chunk[..n]);
    };
    let (head, parsed_len) = parse_response_head(&buffer)?;
    if parsed_len != head_len {
        return Err("response: head framing mismatch".into());
    }
    let mut body_bytes = buffer[head_len..].to_vec();
    let no_body = request.method == Method::Head
        || head.status == 204
        || head.status == 304
        || (100..200).contains(&head.status);
    let body = if no_body {
        Vec::new()
    } else {
        let chunked = head.headers.iter().any(|(name, value)| {
            name.eq_ignore_ascii_case("transfer-encoding")
                && value.split(',').any(|part| part.trim().eq_ignore_ascii_case("chunked"))
        });
        if chunked {
            read_to_limit(&mut stream, &mut body_bytes)?;
            let (decoded, _) = decode_chunked(&body_bytes)?;
            decoded
        } else if let Some((_, length_text)) = head
            .headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        {
            let length: usize =
                length_text.parse().map_err(|_| "response: bad content-length".to_string())?;
            if length > MAX_BODY_BYTES {
                return Err("response: content-length too large".into());
            }
            while body_bytes.len() < length {
                let n = stream.read(&mut chunk).map_err(|e| format!("webfs: read: {e}"))?;
                if n == 0 {
                    return Err("response: truncated body".into());
                }
                body_bytes.extend_from_slice(&chunk[..n]);
            }
            body_bytes.truncate(length);
            body_bytes
        } else {
            read_to_limit(&mut stream, &mut body_bytes)?;
            body_bytes
        }
    };
    Ok(Response { status: head.status, reason: head.reason, headers: head.headers, body })
}

fn read_to_limit(stream: &mut TcpStream, out: &mut Vec<u8>) -> Result<(), String> {
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream.read(&mut chunk).map_err(|e| format!("webfs: read: {e}"))?;
        if n == 0 {
            return Ok(());
        }
        if out.len() + n > MAX_BODY_BYTES {
            return Err("response: body too large".into());
        }
        out.extend_from_slice(&chunk[..n]);
    }
}

/// Fetch a URL following up to `max_redirects` 3xx redirects.
pub fn fetch_following(request: &FetchRequest, max_redirects: usize) -> Result<Response, String> {
    let mut method = request.method;
    let mut url = request.url.clone();
    let mut body = request.body.clone();
    let mut redirects = 0usize;
    loop {
        let current = FetchRequest {
            method,
            url: url.clone(),
            headers: request.headers.clone(),
            body: body.clone(),
            user_agent: request.user_agent.clone(),
            timeout_ms: request.timeout_ms,
        };
        let response = fetch_single(&current)?;
        if matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            if let Some(location) = response.header("location").map(str::to_string) {
                if redirects >= max_redirects {
                    return Err(format!("webfs: too many redirects (cap {max_redirects})"));
                }
                let next = Url::resolve(&url, &location)
                    .map_err(|e| format!("webfs: bad redirect location: {e}"))?;
                match response.status {
                    303 => {
                        method = Method::Get;
                        body.clear();
                    }
                    301 | 302 => {
                        if method == Method::Post {
                            method = Method::Get;
                            body.clear();
                        }
                    }
                    _ => {}
                }
                url = next;
                redirects += 1;
                continue;
            }
        }
        return Ok(response);
    }
}
