//! The exported `/mnt/web` 9P2000 tree.

use std::collections::BTreeMap;

use r9_9p::{
    DMDIR, Fid, Handler, Qid, Result, STREAM_OPEN_READ, Stat, VolatilityClass,
};

use crate::http::{self, FetchRequest, Method};
use crate::url::{Url, validate_url_text};

const DEFAULT_USER_AGENT: &str = "webfs";
const DEFAULT_TIMEOUT_MS: u64 = 30_000;
const MAX_REDIRECTS: usize = 10;
const MAX_CTL_LINE: usize = 4096;
const STREAM_CREDIT_WINDOW: u32 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParsedField {
    Url,
    Scheme,
    Host,
    Port,
    Path,
    Query,
    Fragment,
}

impl ParsedField {
    pub const ALL: [ParsedField; 7] = [
        ParsedField::Url,
        ParsedField::Scheme,
        ParsedField::Host,
        ParsedField::Port,
        ParsedField::Path,
        ParsedField::Query,
        ParsedField::Fragment,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ParsedField::Url => "url",
            ParsedField::Scheme => "scheme",
            ParsedField::Host => "host",
            ParsedField::Port => "port",
            ParsedField::Path => "path",
            ParsedField::Query => "query",
            ParsedField::Fragment => "fragment",
        }
    }

    pub fn from_name(name: &str) -> Option<ParsedField> {
        ParsedField::ALL.iter().copied().find(|field| field.as_str() == name)
    }

    pub fn value(self, url: &Url) -> String {
        match self {
            ParsedField::Url => url.canonical(),
            ParsedField::Scheme => url.scheme.clone(),
            ParsedField::Host => url.host.clone(),
            ParsedField::Port => url.port_string(),
            ParsedField::Path => url.path.clone(),
            ParsedField::Query => url.query.clone().unwrap_or_default(),
            ParsedField::Fragment => url.fragment.clone().unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Root,
    Ctl,
    Clone,
    CloneOpened(u32),
    Conn(u32),
    ConnCtl(u32),
    Body(u32),
    PostBody(u32),
    Parsed(u32),
    ParsedField(u32, ParsedField),
    Header(u32, String),
}

impl Node {
    fn is_dir(&self) -> bool {
        matches!(self, Node::Root | Node::Conn(_) | Node::Parsed(_))
    }

    fn name(&self) -> Vec<u8> {
        match self {
            Node::Root => b"/".to_vec(),
            Node::Ctl => b"ctl".to_vec(),
            Node::Clone | Node::CloneOpened(_) => b"clone".to_vec(),
            Node::Conn(id) => id.to_string().into_bytes(),
            Node::ConnCtl(_) => b"ctl".to_vec(),
            Node::Body(_) => b"body".to_vec(),
            Node::PostBody(_) => b"postbody".to_vec(),
            Node::Parsed(_) => b"parsed".to_vec(),
            Node::ParsedField(_, field) => field.as_str().as_bytes().to_vec(),
            Node::Header(_, name) => name.as_bytes().to_vec(),
        }
    }

    fn path(&self) -> u64 {
        match self {
            Node::Root => 1,
            Node::Ctl => 2,
            Node::Clone | Node::CloneOpened(_) => 3,
            Node::Conn(id) => 0x1000 + (*id as u64) * 64,
            Node::ConnCtl(id) => 0x1001 + (*id as u64) * 64,
            Node::Body(id) => 0x1002 + (*id as u64) * 64,
            Node::PostBody(id) => 0x1003 + (*id as u64) * 64,
            Node::Parsed(id) => 0x1004 + (*id as u64) * 64,
            Node::ParsedField(id, field) => {
                0x1005 + (*id as u64) * 64 + *field as u64
            }
            Node::Header(id, name) => {
                0x8000_0000_0000_0000 | ((*id as u64) << 32) | (fnv32(name) as u64)
            }
        }
    }

    fn qid(&self) -> Qid {
        Qid::new(if self.is_dir() { Qid::QTDIR } else { Qid::QTFILE }, 0, self.path())
    }

    fn parent(&self) -> Option<Node> {
        match self {
            Node::Root => None,
            Node::Ctl | Node::Clone | Node::CloneOpened(_) | Node::Conn(_) => Some(Node::Root),
            Node::ConnCtl(id)
            | Node::Body(id)
            | Node::PostBody(id)
            | Node::Parsed(id)
            | Node::Header(id, _) => Some(Node::Conn(*id)),
            Node::ParsedField(id, _) => Some(Node::Parsed(*id)),
        }
    }
}

fn fnv32(text: &str) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for byte in text.bytes() {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

fn normalize_header_name(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '-')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

struct Connection {
    url_text: Option<String>,
    base_url: Option<Url>,
    method: Method,
    headers: Vec<(String, String)>,
    content_type: Option<String>,
    postbody: Vec<u8>,
    reply: String,
    fetched: Option<Vec<u8>>,
    header_files: BTreeMap<String, String>,
}

impl Connection {
    fn new() -> Connection {
        Connection {
            url_text: None,
            base_url: None,
            method: Method::Get,
            headers: Vec::new(),
            content_type: None,
            postbody: Vec::new(),
            reply: String::new(),
            fetched: None,
            header_files: BTreeMap::new(),
        }
    }

    fn invalidate(&mut self) {
        self.fetched = None;
        self.header_files.clear();
    }
}

pub struct WebFs {
    user_agent: String,
    timeout_ms: u64,
    root_reply: String,
    next_conn: u32,
    conns: BTreeMap<u32, Connection>,
}

impl WebFs {
    pub fn new(user_agent: Option<&str>) -> Self {
        WebFs {
            user_agent: user_agent.unwrap_or(DEFAULT_USER_AGENT).to_string(),
            timeout_ms: DEFAULT_TIMEOUT_MS,
            root_reply: "webfs 1\n".to_string(),
            next_conn: 0,
            conns: BTreeMap::new(),
        }
    }

    fn node_of(fid: &Fid<Node>) -> Node {
        fid.aux.clone().unwrap_or(Node::Root)
    }

    fn resolved_url(&self, id: u32) -> Result<Url> {
        let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
        let text = conn.url_text.as_deref().ok_or_else(|| "webfs: url not set".to_string())?;
        match &conn.base_url {
            Some(base) => Url::resolve(base, text),
            None => Url::parse(text),
        }
    }

    fn dir_entries(&self, node: &Node) -> Vec<(Vec<u8>, Node)> {
        match node {
            Node::Root => {
                let mut entries = vec![
                    (b"ctl".to_vec(), Node::Ctl),
                    (b"clone".to_vec(), Node::Clone),
                ];
                for id in self.conns.keys() {
                    entries.push((id.to_string().into_bytes(), Node::Conn(*id)));
                }
                entries
            }
            Node::Conn(id) => {
                let mut entries = vec![
                    (b"ctl".to_vec(), Node::ConnCtl(*id)),
                    (b"body".to_vec(), Node::Body(*id)),
                    (b"postbody".to_vec(), Node::PostBody(*id)),
                    (b"parsed".to_vec(), Node::Parsed(*id)),
                ];
                if let Some(conn) = self.conns.get(id) {
                    for name in conn.header_files.keys() {
                        entries.push((name.as_bytes().to_vec(), Node::Header(*id, name.clone())));
                    }
                }
                entries
            }
            Node::Parsed(id) => ParsedField::ALL
                .iter()
                .map(|field| (field.as_str().as_bytes().to_vec(), Node::ParsedField(*id, *field)))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn file_length(&self, node: &Node) -> i64 {
        match node {
            Node::Ctl => self.root_reply.len() as i64,
            Node::ConnCtl(id) => {
                self.conns.get(id).map_or(0, |conn| conn.reply.len()) as i64
            }
            Node::Body(id) => self
                .conns
                .get(id)
                .and_then(|conn| conn.fetched.as_ref())
                .map_or(0, |body| body.len() as i64),
            Node::PostBody(id) => {
                self.conns.get(id).map_or(0, |conn| conn.postbody.len()) as i64
            }
            Node::ParsedField(id, field) => self
                .resolved_url(*id)
                .map_or(0, |url| field.value(&url).len() as i64 + 1),
            Node::Header(id, name) => self
                .conns
                .get(id)
                .and_then(|conn| conn.header_files.get(name))
                .map_or(0, |value| value.len() as i64 + 1),
            _ => 0,
        }
    }

    fn stat_of(&self, node: &Node, uid: &[u8]) -> Stat {
        let dir = node.is_dir();
        Stat {
            r#type: 0,
            dev: 0,
            qid: node.qid(),
            mode: if dir { DMDIR | 0o555 } else { 0o666 },
            atime: 0,
            mtime: 0,
            length: if dir { 0 } else { self.file_length(node) },
            name: node.name(),
            uid: uid.to_vec(),
            gid: b"web".to_vec(),
            muid: Vec::new(),
        }
    }

    fn dir_bytes(&self, node: &Node, uid: &[u8]) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for (name, child) in self.dir_entries(node) {
            let mut stat = self.stat_of(&child, uid);
            stat.name = name;
            let bytes = stat.to_vec().ok_or_else(|| "stat record too large".to_string())?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    fn root_ctl_write(&mut self, data: &[u8]) -> Result<u32> {
        let text = std::str::from_utf8(data).map_err(|_| "ctl: not UTF-8".to_string())?;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if line.len() > MAX_CTL_LINE {
                return Err("ctl: line too long".into());
            }
            let (command, rest) = match line.split_once(char::is_whitespace) {
                Some((command, rest)) => (command, rest.trim()),
                None => (line, ""),
            };
            match command {
                "useragent" => {
                    if rest.is_empty() {
                        return Err("ctl: useragent requires a value".into());
                    }
                    http::validate_header_value(rest)?;
                    self.user_agent = rest.to_string();
                }
                "timeout" => {
                    let ms: u64 =
                        rest.parse().map_err(|_| format!("ctl: bad timeout {rest:?}"))?;
                    if ms == 0 || ms > 3_600_000 {
                        return Err("ctl: timeout out of range".into());
                    }
                    self.timeout_ms = ms;
                }
                "flushauth" => {}
                other => return Err(format!("ctl: unknown command {other:?}")),
            }
        }
        self.root_reply = "ok\n".to_string();
        Ok(data.len() as u32)
    }

    fn conn_ctl_write(&mut self, id: u32, data: &[u8]) -> Result<u32> {
        let conn = self.conns.get_mut(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
        let text = std::str::from_utf8(data).map_err(|_| "ctl: not UTF-8".to_string())?;
        for raw_line in text.lines() {
            let line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if line.len() > MAX_CTL_LINE {
                return Err("ctl: line too long".into());
            }
            let (command, rest) = match line.split_once(char::is_whitespace) {
                Some((command, rest)) => (command, rest.trim()),
                None => (line, ""),
            };
            match command {
                "url" => {
                    validate_url_text(rest)?;
                    if rest.is_empty() {
                        return Err("url: empty url".into());
                    }
                    if has_scheme(rest) {
                        let _ = Url::parse(rest)?;
                    }
                    conn.url_text = Some(rest.to_string());
                    conn.invalidate();
                }
                "baseurl" => {
                    validate_url_text(rest)?;
                    let base = Url::parse(rest)?;
                    conn.base_url = Some(base);
                    conn.invalidate();
                }
                "request" => {
                    conn.method = Method::parse(rest)?;
                    conn.invalidate();
                }
                "headers" => {
                    let (name, value) =
                        rest.split_once(':').ok_or_else(|| "headers: expected Name: value".to_string())?;
                    let name = name.trim();
                    let value = value.trim();
                    http::validate_header_name(name)?;
                    http::validate_header_value(value)?;
                    if name.eq_ignore_ascii_case("host")
                        || name.eq_ignore_ascii_case("content-length")
                        || name.eq_ignore_ascii_case("connection")
                        || name.eq_ignore_ascii_case("transfer-encoding")
                    {
                        return Err(format!("headers: reserved header {name:?}"));
                    }
                    conn.headers.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
                    conn.headers.push((name.to_string(), value.to_string()));
                    conn.invalidate();
                }
                "contenttype" => {
                    http::validate_header_value(rest)?;
                    if rest.is_empty() {
                        return Err("contenttype: empty value".into());
                    }
                    conn.content_type = Some(rest.to_string());
                    conn.invalidate();
                }
                other => return Err(format!("ctl: unknown command {other:?}")),
            }
        }
        conn.reply = "ok\n".to_string();
        Ok(data.len() as u32)
    }

    fn postbody_write(&mut self, id: u32, offset: i64, data: &[u8]) -> Result<u32> {
        if offset < 0 {
            return Err("bad offset".into());
        }
        let conn = self.conns.get_mut(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
        let start = offset as usize;
        if start > conn.postbody.len() {
            return Err("postbody: non-contiguous write".into());
        }
        if start == conn.postbody.len() {
            conn.postbody.extend_from_slice(data);
        } else {
            let end = start + data.len();
            if end <= conn.postbody.len() {
                conn.postbody[start..end].copy_from_slice(data);
            } else {
                let overlap = conn.postbody.len() - start;
                conn.postbody[start..].copy_from_slice(&data[..overlap]);
                conn.postbody.extend_from_slice(&data[overlap..]);
            }
        }
        conn.invalidate();
        Ok(data.len() as u32)
    }

    fn ensure_fetched(&mut self, id: u32) -> Result<()> {
        if self.conns.get(&id).and_then(|conn| conn.fetched.as_ref()).is_some() {
            return Ok(());
        }
        let url = self.resolved_url(id)?;
        if url.scheme == "https" {
            return Err("webfs: tls not configured".into());
        }
        let (method, headers, body, user_agent, timeout_ms) = {
            let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
            let mut headers = conn.headers.clone();
            if let Some(content_type) = &conn.content_type {
                if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("content-type")) {
                    headers.push(("Content-Type".to_string(), content_type.clone()));
                }
            }
            let body = if conn.method == Method::Post { conn.postbody.clone() } else { Vec::new() };
            (conn.method, headers, body, self.user_agent.clone(), self.timeout_ms)
        };
        let request = FetchRequest { method, url, headers, body, user_agent, timeout_ms };
        let response = http::fetch_following(&request, MAX_REDIRECTS)?;
        let conn = self.conns.get_mut(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
        let mut header_files = BTreeMap::new();
        for (name, value) in &response.headers {
            let key = normalize_header_name(name);
            if !key.is_empty() {
                header_files.insert(key, value.trim().to_string());
            }
        }
        let status = if response.reason.is_empty() {
            response.status.to_string()
        } else {
            format!("{} {}", response.status, response.reason)
        };
        header_files.insert("status".to_string(), status);
        conn.header_files = header_files;
        conn.fetched = Some(response.body);
        Ok(())
    }
}

fn has_scheme(input: &str) -> bool {
    let Some(colon) = input.find(':') else { return false };
    if input[..colon].contains(['/', '?', '#']) {
        return false;
    }
    let scheme = &input[..colon];
    let mut bytes = scheme.bytes();
    let Some(first) = bytes.next() else { return false };
    first.is_ascii_alphabetic()
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

impl Handler for WebFs {
    type Aux = Node;

    fn name(&self) -> &str {
        "webfs"
    }

    fn attach(&mut self, fid: &mut Fid<Node>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        fid.aux = Some(Node::Root);
        Ok(Node::Root.qid())
    }

    fn clone(&mut self, from: &Fid<Node>, to: &mut Fid<Node>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Node>, name: &[u8]) -> Result<Qid> {
        let node = Self::node_of(fid);
        if name == b"." {
            return Ok(node.qid());
        }
        if name == b".." {
            let parent = node.parent().ok_or_else(|| "walk in non-directory".to_string())?;
            fid.aux = Some(parent.clone());
            return Ok(parent.qid());
        }
        let text = std::str::from_utf8(name).map_err(|_| "bad name".to_string())?;
        let child = match &node {
            Node::Root => match text {
                "ctl" => Node::Ctl,
                "clone" => Node::Clone,
                _ => {
                    let id: u32 =
                        text.parse().map_err(|_| format!("file does not exist: {text}"))?;
                    if !self.conns.contains_key(&id) {
                        return Err(format!("file does not exist: {text}"));
                    }
                    Node::Conn(id)
                }
            },
            Node::Conn(id) => match text {
                "ctl" => Node::ConnCtl(*id),
                "body" => Node::Body(*id),
                "postbody" => Node::PostBody(*id),
                "parsed" => Node::Parsed(*id),
                _ => {
                    let conn =
                        self.conns.get(id).ok_or_else(|| format!("webfs: no connection {id}"))?;
                    if conn.header_files.contains_key(text) {
                        Node::Header(*id, text.to_string())
                    } else {
                        return Err(format!("file does not exist: {text}"));
                    }
                }
            },
            Node::Parsed(id) => {
                let field = ParsedField::from_name(text)
                    .ok_or_else(|| format!("file does not exist: {text}"))?;
                Node::ParsedField(*id, field)
            }
            _ => return Err("walk in non-directory".to_string()),
        };
        fid.aux = Some(child.clone());
        Ok(child.qid())
    }

    fn open(&mut self, fid: &mut Fid<Node>, mode: u8) -> Result<(Qid, u32)> {
        let _ = mode;
        match Self::node_of(fid) {
            Node::Clone => {
                let id = self.next_conn;
                self.next_conn = self.next_conn.wrapping_add(1);
                self.conns.insert(id, Connection::new());
                fid.aux = Some(Node::CloneOpened(id));
                Ok((Node::CloneOpened(id).qid(), 0))
            }
            _ => Ok((fid.qid, 0)),
        }
    }

    fn read(&mut self, fid: &mut Fid<Node>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if offset < 0 {
            return Err("bad offset".into());
        }
        let node = Self::node_of(fid);
        if node.is_dir() {
            let bytes = self.dir_bytes(&node, &fid.uid)?;
            let start = offset as usize;
            if start >= bytes.len() {
                return Ok(0);
            }
            let n = (bytes.len() - start).min(buf.len());
            buf[..n].copy_from_slice(&bytes[start..start + n]);
            return Ok(n);
        }
        let bytes: Vec<u8> = match node {
            Node::Ctl => self.root_reply.clone().into_bytes(),
            Node::Clone => return Err("open clone to allocate a connection".into()),
            Node::CloneOpened(id) => format!("{id}\n").into_bytes(),
            Node::ConnCtl(id) => {
                let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
                conn.reply.clone().into_bytes()
            }
            Node::Body(id) => {
                self.ensure_fetched(id)?;
                let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
                conn.fetched.clone().unwrap_or_default()
            }
            Node::PostBody(id) => {
                let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
                conn.postbody.clone()
            }
            Node::ParsedField(id, field) => {
                let url = self.resolved_url(id)?;
                format!("{}\n", field.value(&url)).into_bytes()
            }
            Node::Header(id, name) => {
                let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
                let value = conn
                    .header_files
                    .get(&name)
                    .ok_or_else(|| format!("file does not exist: {name}"))?;
                format!("{value}\n").into_bytes()
            }
            _ => return Err("not a file".into()),
        };
        let start = offset as usize;
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = (bytes.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<Node>, offset: i64, data: &[u8]) -> Result<u32> {
        if offset < 0 {
            return Err("bad offset".into());
        }
        match Self::node_of(fid) {
            Node::Ctl => self.root_ctl_write(data),
            Node::Clone => Err("open clone to allocate a connection".into()),
            Node::CloneOpened(id) | Node::ConnCtl(id) => self.conn_ctl_write(id, data),
            Node::PostBody(id) => self.postbody_write(id, offset, data),
            Node::Body(_) | Node::ParsedField(_, _) | Node::Header(_, _) => {
                Err("read only file".into())
            }
            Node::Root | Node::Conn(_) | Node::Parsed(_) => Err("is a directory".into()),
        }
    }

    fn stat(&mut self, fid: &Fid<Node>) -> Result<Stat> {
        let node = Self::node_of(fid);
        Ok(self.stat_of(&node, &fid.uid))
    }

    fn volatility(&self, _fid: &Fid<Node>) -> VolatilityClass {
        // Bodies, ctl replies, parsed fields and fetched headers are all
        // synthetic snapshots of mutable connection state.
        VolatilityClass::Volatile
    }

    fn stream_marked(&self, fid: &Fid<Node>) -> bool {
        matches!(Self::node_of(fid), Node::Body(_))
    }

    fn stream_open(
        &mut self,
        fid: &mut Fid<Node>,
        _stream_id: u32,
        flags: u16,
        _offset: u64,
    ) -> Result<u32> {
        let Node::Body(id) = Self::node_of(fid) else {
            return Err("stream not supported".into());
        };
        if flags & STREAM_OPEN_READ == 0 {
            return Err("stream is not open for reading".into());
        }
        self.ensure_fetched(id)?;
        Ok(STREAM_CREDIT_WINDOW)
    }

    fn stream_read(
        &mut self,
        fid: &mut Fid<Node>,
        _stream_id: u32,
        offset: u64,
        count: u32,
        _deadline_ns: Option<u64>,
    ) -> Result<Vec<u8>> {
        let Node::Body(id) = Self::node_of(fid) else {
            return Err("stream not supported".into());
        };
        self.ensure_fetched(id)?;
        let conn = self.conns.get(&id).ok_or_else(|| format!("webfs: no connection {id}"))?;
        let body = conn.fetched.as_deref().unwrap_or(&[]);
        let start = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        if start >= body.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(body.len());
        Ok(body[start..end].to_vec())
    }

    fn stream_credit(
        &mut self,
        _fid: &mut Fid<Node>,
        _stream_id: u32,
        count: u32,
    ) -> Result<u32> {
        Ok(if count == 0 { STREAM_CREDIT_WINDOW } else { count.min(STREAM_CREDIT_WINDOW) })
    }

    fn stream_fin(&mut self, _fid: &mut Fid<Node>, _stream_id: u32) -> Result<()> {
        Ok(())
    }
}
