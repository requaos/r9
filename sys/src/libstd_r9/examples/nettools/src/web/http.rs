//! HTTP/1.1 in safe Rust: URLs, requests, responses, the `hget` client,
//! the `httpd` file server, and the 9P views `httpfile` and `webfs` expose.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};

use crate::cli::Args;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    pub fn parse(text: &str) -> Result<Url, String> {
        let text = text.trim();
        let (scheme, rest) = match text.split_once("://") {
            Some((s, r)) => (s.to_ascii_lowercase(), r),
            None => ("http".into(), text),
        };
        if scheme != "http" && scheme != "https" {
            return Err(format!("unsupported URL scheme: {scheme}"));
        }
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let (host, port) = if authority.starts_with('[') {
            let end = authority.find(']').ok_or("bad IPv6 URL")?;
            let host = authority[1..end].to_string();
            let port = authority[end + 1..].strip_prefix(':').and_then(|p| p.parse().ok());
            (host, port)
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => {
                    (h.to_string(), p.parse().ok())
                }
                _ => (authority.to_string(), None),
            }
        };
        if host.is_empty() {
            return Err("URL has no host".into());
        }
        let default_port = if scheme == "https" { 443 } else { 80 };
        Ok(Url {
            scheme,
            host,
            port: port.unwrap_or(default_port),
            path: if path.is_empty() { "/".into() } else { path.into() },
        })
    }

    pub fn request_target(&self) -> String {
        let p = &self.path;
        if p.starts_with('/') {
            p.clone()
        } else {
            format!("/{p}")
        }
    }

    pub fn host_header(&self) -> String {
        let default = if self.scheme == "https" { 443 } else { 80 };
        if self.port == default {
            self.host.clone()
        } else if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    pub target: String,
    pub version: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn new(method: &str, target: &str) -> Request {
        Request {
            method: method.into(),
            target: target.into(),
            version: "HTTP/1.1".into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers.push((name.into(), value.into()));
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = format!("{} {} {}\r\n", self.method, self.target, self.version).into_bytes();
        let mut has_length = false;
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case("content-length") {
                has_length = true;
            }
            out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        if !has_length && !self.body.is_empty() {
            out.extend_from_slice(format!("Content-Length: {}\r\n", self.body.len()).as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&self.body);
        out
    }

    /// Parse a request head and its body at `buf`'s start.
    pub fn parse(buf: &[u8]) -> Result<(Request, usize), String> {
        let (head, mut used) = head_of(buf)?;
        let text = String::from_utf8_lossy(head);
        let mut lines = text.lines();
        let first = lines.next().ok_or("empty HTTP request")?;
        let mut parts = first.split_whitespace();
        let method = parts.next().ok_or("bad request line")?.to_string();
        let target = parts.next().ok_or("bad request line")?.to_string();
        let version = parts.next().unwrap_or("HTTP/1.0").to_string();
        let mut req = Request { method, target, version, headers: parse_headers(lines)?, body: Vec::new() };
        let len = content_length(&req.headers);
        if len > 0 {
            if buf.len() < used + len {
                return Err("short HTTP request body".into());
            }
            req.body = buf[used..used + len].to_vec();
            used += len;
        }
        Ok((req, used))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub version: String,
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, reason: &str) -> Response {
        Response {
            version: "HTTP/1.1".into(),
            status,
            reason: reason.into(),
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers.push((name.into(), value.into()));
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = format!("{} {} {}\r\n", self.version, self.status, self.reason).into_bytes();
        for (k, v) in &self.headers {
            out.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
        }
        if self.header("content-length").is_none() && self.status != 204 && self.status != 304 {
            out.extend_from_slice(format!("Content-Length: {}\r\n", self.body.len()).as_bytes());
        }
        out.extend_from_slice(b"\r\n");
        out.extend_from_slice(&self.body);
        out
    }

    pub fn parse(buf: &[u8]) -> Result<(Response, usize), String> {
        let (head, mut used) = head_of(buf)?;
        let text = String::from_utf8_lossy(head);
        let mut lines = text.lines();
        let first = lines.next().ok_or("empty HTTP response")?;
        let mut parts = first.splitn(3, ' ');
        let version = parts.next().unwrap_or("HTTP/1.1").to_string();
        let status: u16 = parts.next().ok_or("bad status line")?.parse().map_err(|_| "bad status code")?;
        let reason = parts.next().unwrap_or("").to_string();
        let headers = parse_headers(lines)?;
        let mut resp = Response { version, status, reason, headers, body: Vec::new() };
        if resp.header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
            let (body, n) = decode_chunked(&buf[used..])?;
            resp.body = body;
            used += n;
        } else {
            let len = content_length(&resp.headers);
            let len = if len == 0 && (resp.status == 204 || resp.status == 304) { 0 } else { len };
            if buf.len() < used + len {
                return Err("short HTTP response body".into());
            }
            resp.body = buf[used..used + len].to_vec();
            used += len;
        }
        Ok((resp, used))
    }
}

fn head_of(buf: &[u8]) -> Result<(&[u8], usize), String> {
    let pos = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or("HTTP head not complete")?;
    Ok((&buf[..pos], pos + 4))
}

fn parse_headers<'a>(lines: impl Iterator<Item = &'a str>) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (k, v) = line.split_once(':').ok_or("bad HTTP header")?;
        out.push((k.trim().to_string(), v.trim().to_string()));
    }
    Ok(out)
}

fn content_length(headers: &[(String, String)]) -> usize {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0)
}

fn decode_chunked(buf: &[u8]) -> Result<(Vec<u8>, usize), String> {
    let mut out = Vec::new();
    let mut p = 0;
    loop {
        let line_end = buf[p..].windows(2).position(|w| w == b"\r\n").ok_or("short chunk size")? + p;
        let size_text = String::from_utf8_lossy(&buf[p..line_end]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap().trim(), 16)
            .map_err(|_| "bad chunk size")?;
        p = line_end + 2;
        if size == 0 {
            // The trailer ends with a blank line.
            while p + 1 < buf.len() && &buf[p..p + 2] != b"\r\n" {
                p += 1;
            }
            return Ok((out, (p + 2).min(buf.len())));
        }
        if buf.len() < p + size + 2 {
            return Err("short chunk body".into());
        }
        out.extend_from_slice(&buf[p..p + size]);
        p += size + 2;
    }
}

/// Read a response from a stream, honouring content-length or chunking.
pub fn read_response(reader: &mut dyn BufRead) -> Result<Response, String> {
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("connection closed before response".into());
        }
        head.extend_from_slice(line.as_bytes());
        if line == "\r\n" || line == "\n" {
            break;
        }
        if head.len() > 64 * 1024 {
            return Err("HTTP head too large".into());
        }
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.lines();
    let first = lines.next().ok_or("empty response")?;
    let mut parts = first.splitn(3, ' ');
    let version = parts.next().unwrap_or("HTTP/1.1").to_string();
    let status: u16 = parts.next().ok_or("bad status line")?.parse().map_err(|_| "bad status")?;
    let reason = parts.next().unwrap_or("").to_string();
    let headers = parse_headers(lines)?;
    let mut resp = Response { version, status, reason, headers, body: Vec::new() };
    if resp.header("transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        loop {
            let mut_line = read_line_bytes(reader)?;
            let size_text = String::from_utf8_lossy(&mut_line);
            let size = usize::from_str_radix(size_text.trim(), 16).map_err(|_| "bad chunk size")?;
            if size == 0 {
                let _ = read_line_bytes(reader);
                break;
            }
            let mut chunk = vec![0u8; size];
            reader.read_exact(&mut chunk).map_err(|e| e.to_string())?;
            resp.body.extend_from_slice(&chunk);
            let _ = read_line_bytes(reader);
        }
    } else if let Some(len) = resp.header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        resp.body.resize(len, 0);
        reader.read_exact(&mut resp.body).map_err(|e| e.to_string())?;
    } else if resp.status != 204 && resp.status != 304 {
        reader.read_to_end(&mut resp.body).map_err(|e| e.to_string())?;
    }
    Ok(resp)
}

fn read_line_bytes(reader: &mut dyn BufRead) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    reader.read_until(b'\n', &mut line).map_err(|e| e.to_string())?;
    Ok(line)
}

/// Request `url` over `stream` (already connected) and read its answer.
pub fn fetch(stream: &mut TcpStream, url: &Url, method: &str, extra: &[(String, String)]) -> Result<Response, String> {
    let mut req = Request::new(method, &url.request_target());
    req.set_header("Host", &url.host_header());
    req.set_header("User-Agent", "nettools/1.0");
    req.set_header("Accept", "*/*");
    req.set_header("Connection", "close");
    for (k, v) in extra {
        req.set_header(k, v);
    }
    stream.write_all(&req.encode()).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream.try_clone().map_err(|e| e.to_string())?);
    read_response(&mut reader)
}

pub fn connect(url: &Url) -> Result<TcpStream, String> {
    TcpStream::connect((url.host.as_str(), url.port)).map_err(|e| format!("{}:{}: {e}", url.host, url.port))
}

/// `hget [-d] [-o file] [-H 'Name: value'] url`: the HTTP client.
pub fn cmd_hget(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "oH") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "hget: {e}");
            return 2;
        }
    };
    let Some(text) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: hget [-d] [-o file] [-H 'Name: value'] url");
        return 2;
    };
    let url = match Url::parse(text) {
        Ok(u) => u,
        Err(e) => {
            let _ = writeln!(stderr, "hget: {e}");
            return 2;
        }
    };
    let mut extra = Vec::new();
    if let Some(h) = a.value('H') {
        for line in h.split("\\n") {
            if let Some((k, v)) = line.split_once(':') {
                extra.push((k.trim().to_string(), v.trim().to_string()));
            }
        }
    }
    let mut stream = match connect(&url) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "hget: {e}");
            return 1;
        }
    };
    let resp = match fetch(&mut stream, &url, "GET", &extra) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(stderr, "hget: {e}");
            return 1;
        }
    };
    if a.has('d') {
        let _ = writeln!(stdout, "HTTP {} {}", resp.status, resp.reason);
        for (k, v) in &resp.headers {
            let _ = writeln!(stdout, "{k}: {v}");
        }
        let _ = writeln!(stdout);
    }
    if resp.status >= 400 {
        let _ = writeln!(stderr, "hget: HTTP {} {}", resp.status, resp.reason);
    }
    match a.value('o') {
        Some(path) => {
            if let Err(e) = std::fs::write(path, &resp.body) {
                let _ = writeln!(stderr, "hget: {path}: {e}");
                return 1;
            }
        }
        None => {
            if stdout.write_all(&resp.body).is_err() {
                return 1;
            }
        }
    }
    if resp.status >= 400 {
        1
    } else {
        0
    }
}

/// A byte range from a `Range: bytes=start-end` header.
pub fn parse_range(header: &str, len: usize) -> Option<(usize, usize)> {
    let spec = header.strip_prefix("bytes=")?.split(',').next()?;
    let (start, end) = spec.split_once('-')?;
    if start.is_empty() {
        let n: usize = end.parse().ok()?;
        return Some((len.saturating_sub(n), len.saturating_sub(1)));
    }
    let start: usize = start.parse().ok()?;
    let end = if end.is_empty() { len.saturating_sub(1) } else { end.parse().ok()? };
    (start <= end && start < len).then_some((start, end.min(len.saturating_sub(1))))
}

fn content_type(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html; charset=utf-8",
        "txt" | "md" => "text/plain; charset=utf-8",
        "css" => "text/css",
        "js" => "application/javascript",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

/// One request against a document root, with no sockets involved.
pub fn handle_request(root: &Path, req: &Request) -> Response {
    if req.method != "GET" && req.method != "HEAD" {
        let mut r = Response::new(405, "Method Not Allowed");
        r.set_header("Allow", "GET, HEAD");
        return r;
    }
    let target = req.target.split(['?', '#']).next().unwrap_or("/");
    let decoded = percent_decode(target);
    if decoded.split('/').any(|c| c == "..") {
        return Response::new(403, "Forbidden");
    }
    let mut path = root.to_path_buf();
    for part in decoded.trim_start_matches('/').split('/') {
        if !part.is_empty() {
            path.push(part);
        }
    }
    if path.is_dir() {
        let index = path.join("index.html");
        if index.is_file() {
            path = index;
        } else {
            let body = directory_listing(&path, target);
            let mut r = Response::new(200, "OK");
            r.set_header("Content-Type", "text/html; charset=utf-8");
            r.body = body.into_bytes();
            return r;
        }
    }
    let Ok(data) = std::fs::read(&path) else {
        return Response::new(404, "Not Found");
    };
    let mut r = Response::new(200, "OK");
    r.set_header("Content-Type", content_type(&path));
    r.set_header("Accept-Ranges", "bytes");
    if let Some(range) = req.header("range").and_then(|h| parse_range(h, data.len())) {
        let (start, end) = range;
        r.status = 206;
        r.reason = "Partial Content".into();
        r.set_header("Content-Range", &format!("bytes {start}-{end}/{}", data.len()));
        r.body = data[start..=end].to_vec();
    } else {
        r.body = data;
    }
    if req.method == "HEAD" {
        r.set_header("Content-Length", &r.body.len().to_string());
        r.body.clear();
    }
    r
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn directory_listing(path: &Path, target: &str) -> String {
    let mut out = format!(
        "<!doctype html><html><head><title>Index of {}</title></head><body><h1>Index of {}</h1><ul>",
        html_escape(target),
        html_escape(target)
    );
    if target != "/" {
        out.push_str("<li><a href=\"../\">../</a></li>");
    }
    let mut entries: Vec<_> = std::fs::read_dir(path).into_iter().flatten().flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let slash = if entry.path().is_dir() { "/" } else { "" };
        out.push_str(&format!(
            "<li><a href=\"{}{}\">{}{}</a></li>",
            html_escape(&name),
            slash,
            html_escape(&name),
            slash
        ));
    }
    out.push_str("</ul></body></html>\n");
    out
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Serve a document root until stopped (one request with `-1`).
pub fn cmd_httpd(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "dlrw") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "httpd: {e}");
            return 2;
        }
    };
    let root = PathBuf::from(a.value('d').unwrap_or("."));
    let addr = a.value('l').unwrap_or("0.0.0.0:80");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "httpd: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1') || a.has('r');
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        serve_connection(&mut stream, &root);
        if one {
            return 0;
        }
    }
    0
}

pub fn serve_connection(stream: &mut TcpStream, root: &Path) {
    let mut reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    let mut head = Vec::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        head.extend_from_slice(line.as_bytes());
        if line == "\r\n" || line == "\n" {
            break;
        }
        if head.len() > 64 * 1024 {
            return;
        }
    }
    let text = String::from_utf8_lossy(&head);
    let mut lines = text.lines();
    let Some(first) = lines.next() else { return };
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let version = parts.next().unwrap_or("HTTP/1.0").to_string();
    let headers = match parse_headers(lines) {
        Ok(h) => h,
        Err(_) => return,
    };
    let req = Request { method, target, version, headers, body: Vec::new() };
    let resp = handle_request(root, &req);
    let _ = stream.write_all(&resp.encode());
}

/// The URL a `webfs` control write names, and the cached body it fetches.
#[derive(Debug, Clone, Default)]
pub struct WebCache {
    pub url: Option<Url>,
    pub response: Option<Response>,
}

impl WebCache {
    pub fn load(&mut self, text: &str) -> Result<(), String> {
        let url = Url::parse(text)?;
        let mut stream = connect(&url)?;
        let resp = fetch(&mut stream, &url, "GET", &[])?;
        self.url = Some(url);
        self.response = Some(resp);
        Ok(())
    }

    pub fn body(&self) -> &[u8] {
        self.response.as_ref().map(|r| r.body.as_slice()).unwrap_or(&[])
    }
}

/// `webfsget url`: fetch one URL and write its body.
pub fn cmd_webfsget(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "o") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "webfsget: {e}");
            return 2;
        }
    };
    let Some(text) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: webfsget [-o file] url");
        return 2;
    };
    let mut cache = WebCache::default();
    if let Err(e) = cache.load(text) {
        let _ = writeln!(stderr, "webfsget: {e}");
        return 1;
    }
    match a.value('o') {
        Some(path) => {
            if let Err(e) = std::fs::write(path, cache.body()) {
                let _ = writeln!(stderr, "webfsget: {path}: {e}");
                return 1;
            }
        }
        None => {
            if stdout.write_all(cache.body()).is_err() {
                return 1;
            }
        }
    }
    0
}

/// A cookie jar: domain, path, name and value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CookieJar {
    pub cookies: Vec<Cookie>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub domain: String,
    pub path: String,
    pub name: String,
    pub value: String,
    pub secure: bool,
    pub http_only: bool,
}

impl CookieJar {
    pub fn set_from_header(&mut self, url: &Url, header: &str) {
        let mut parts = header.split(';');
        let Some((name, value)) = parts.next().and_then(|p| p.split_once('=')) else { return };
        let mut cookie = Cookie {
            domain: url.host.clone(),
            path: "/".into(),
            name: name.trim().into(),
            value: value.trim().into(),
            secure: false,
            http_only: false,
        };
        for attr in parts {
            let attr = attr.trim();
            if let Some(d) = attr.strip_prefix("Domain=").or_else(|| attr.strip_prefix("domain=")) {
                cookie.domain = d.trim_start_matches('.').to_string();
            } else if let Some(p) = attr.strip_prefix("Path=").or_else(|| attr.strip_prefix("path=")) {
                cookie.path = p.to_string();
            } else if attr.eq_ignore_ascii_case("secure") {
                cookie.secure = true;
            } else if attr.eq_ignore_ascii_case("httponly") {
                cookie.http_only = true;
            }
        }
        self.cookies.retain(|c| !(c.domain == cookie.domain && c.path == cookie.path && c.name == cookie.name));
        self.cookies.push(cookie);
    }

    pub fn header_for(&self, url: &Url) -> String {
        self.cookies
            .iter()
            .filter(|c| url.host == c.domain || url.host.ends_with(&format!(".{}", c.domain)))
            .filter(|c| url.path.starts_with(&c.path))
            .map(|c| format!("{}={}", c.name, c.value))
            .collect::<Vec<_>>()
            .join("; ")
    }

    pub fn to_text(&self) -> String {
        self.cookies
            .iter()
            .map(|c| format!("{} {} {} {} {} {}", c.domain, c.path, c.name, c.value, c.secure as u8, c.http_only as u8))
            .collect::<Vec<_>>()
            .join("\n")
            + if self.cookies.is_empty() { "" } else { "\n" }
    }

    pub fn from_text(text: &str) -> CookieJar {
        let mut jar = CookieJar::default();
        for line in text.lines() {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 4 {
                continue;
            }
            jar.cookies.push(Cookie {
                domain: f[0].into(),
                path: f[1].into(),
                name: f[2].into(),
                value: f[3].into(),
                secure: f.get(4).is_some_and(|v| *v == "1"),
                http_only: f.get(5).is_some_and(|v| *v == "1"),
            });
        }
        jar
    }
}

/// `webcookies [-f jar] -u url [set-cookie...]`: manage a cookie jar.
pub fn cmd_webcookies(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "fu") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "webcookies: {e}");
            return 2;
        }
    };
    let Some(url) = a.value('u').and_then(|u| Url::parse(u).ok()) else {
        let _ = writeln!(stderr, "usage: webcookies [-f jar] -u url [set-cookie...]");
        return 2;
    };
    let path = a.value('f').unwrap_or("/tmp/webcookies");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut jar = CookieJar::from_text(&text);
    for header in &a.operands {
        jar.set_from_header(&url, header);
    }
    if a.operands.is_empty() {
        let _ = writeln!(stdout, "{}", jar.header_for(&url));
    } else {
        if let Err(e) = std::fs::write(path, jar.to_text()) {
            let _ = writeln!(stderr, "webcookies: {path}: {e}");
            return 1;
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_split() {
        let u = Url::parse("http://example.com:8080/a?b=1").unwrap();
        assert_eq!(u.host, "example.com");
        assert_eq!(u.port, 8080);
        assert_eq!(u.request_target(), "/a?b=1");
        assert_eq!(u.host_header(), "example.com:8080");
        assert_eq!(Url::parse("https://[::1]/").unwrap().host, "::1");
    }

    #[test]
    fn requests_and_responses_round_trip() {
        let mut req = Request::new("POST", "/x");
        req.set_header("Host", "h");
        req.body = b"body".to_vec();
        let wire = req.encode();
        let (parsed, used) = Request::parse(&wire).unwrap();
        assert_eq!(used, wire.len());
        assert_eq!((parsed.method.as_str(), parsed.target.as_str()), ("POST", "/x"));
        assert_eq!(parsed.body, b"body");
        assert_eq!(parsed.header("host"), Some("h"));

        let mut resp = Response::new(200, "OK");
        resp.set_header("Content-Type", "text/plain");
        resp.body = b"hello".to_vec();
        let wire = resp.encode();
        let (parsed, used) = Response::parse(&wire).unwrap();
        assert_eq!(used, wire.len());
        assert_eq!((parsed.status, parsed.body.as_slice()), (200, b"hello".as_slice()));
        assert_eq!(parsed.header("content-type"), Some("text/plain"));
    }

    #[test]
    fn chunked_responses_decode() {
        let wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let (r, used) = Response::parse(wire).unwrap();
        assert_eq!(r.body, b"hello world");
        assert_eq!(used, wire.len());
    }

    #[test]
    fn ranges_and_paths() {
        assert_eq!(parse_range("bytes=2-4", 10), Some((2, 4)));
        assert_eq!(parse_range("bytes=8-", 10), Some((8, 9)));
        assert_eq!(parse_range("bytes=-3", 10), Some((7, 9)));
        assert_eq!(parse_range("bytes=20-", 10), None);
    }

    #[test]
    fn httpd_serves_ranges() {
        let dir = std::env::temp_dir().join(format!("nettools-http-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("f.txt"), b"0123456789").unwrap();
        let mut req = Request::new("GET", "/f.txt");
        req.set_header("Range", "bytes=2-4");
        let resp = handle_request(&dir, &req);
        assert_eq!(resp.status, 206);
        assert_eq!(resp.body, b"234");
        assert_eq!(resp.header("content-range"), Some("bytes 2-4/10"));
        let req = Request::new("GET", "/missing");
        assert_eq!(handle_request(&dir, &req).status, 404);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hget_round_trip_over_loopback() {
        let dir = std::env::temp_dir().join(format!("nettools-httpd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello.txt"), b"from httpd").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let root = dir.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            serve_connection(&mut s, &root);
        });
        let url = Url::parse(&format!("http://{addr}/hello.txt")).unwrap();
        let mut stream = connect(&url).unwrap();
        let resp = fetch(&mut stream, &url, "GET", &[]).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"from httpd");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cookies_round_trip() {
        let url = Url::parse("http://example.com/a/b").unwrap();
        let mut jar = CookieJar::default();
        jar.set_from_header(&url, "session=abc; Path=/a; Secure");
        assert_eq!(jar.header_for(&url), "session=abc");
        assert_eq!(CookieJar::from_text(&jar.to_text()), jar);
    }
}
