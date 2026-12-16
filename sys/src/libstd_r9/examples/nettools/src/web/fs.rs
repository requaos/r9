//! `httpfile` and `webfs` — the 9P faces of an HTTP resource.

use r9_9p::postmount;
use r9_9p::{Fid, Handler, Qid, Stat, DMDIR, DMREAD, DMWRITE, Result};

use crate::web::http::{Response, Url, connect, fetch};

/// Fetch one byte range; a server that ignores `Range` is sliced locally.
pub fn fetch_range(url: &Url, offset: u64, count: usize) -> std::result::Result<Vec<u8>, String> {
    let mut stream = connect(url)?;
    let end = offset.saturating_add(count as u64).saturating_sub(1);
    let range = format!("bytes={offset}-{end}");
    let resp = fetch(&mut stream, url, "GET", &[("Range".into(), range)])?;
    if resp.status >= 400 {
        return Err(format!("HTTP {} {}", resp.status, resp.reason));
    }
    if resp.status == 206 {
        return Ok(resp.body);
    }
    let start = offset as usize;
    Ok(resp.body.get(start..).unwrap_or(&[]).iter().copied().take(count).collect())
}

/// Probe a resource's length with HEAD.
pub fn content_length(url: &Url) -> Option<u64> {
    let mut stream = connect(url).ok()?;
    let resp = fetch(&mut stream, url, "HEAD", &[]).ok()?;
    resp.header("content-length").and_then(|v| v.parse().ok())
}

#[derive(Debug)]
pub struct HttpFile {
    pub url: Url,
    pub body: Vec<u8>,
    pub range: bool,
    pub status: u16,
}

impl HttpFile {
    pub fn new(url: Url) -> HttpFile {
        HttpFile { url, body: Vec::new(), range: true, status: 0 }
    }

    fn fetch_all(&mut self) -> std::result::Result<(), String> {
        let mut stream = connect(&self.url)?;
        let resp: Response = fetch(&mut stream, &self.url, "GET", &[])?;
        self.status = resp.status;
        self.body = resp.body;
        Ok(())
    }

    fn read_at(&mut self, offset: u64, count: usize) -> std::result::Result<Vec<u8>, String> {
        if self.range {
            fetch_range(&self.url, offset, count)
        } else {
            if self.body.is_empty() {
                self.fetch_all()?;
            }
            let start = (offset as usize).min(self.body.len());
            Ok(self.body[start..].iter().copied().take(count).collect())
        }
    }
}

fn file_qid() -> Qid {
    Qid { r#type: Qid::QTFILE, vers: 0, path: 2 }
}

fn root_qid() -> Qid {
    Qid { r#type: Qid::QTDIR, vers: 0, path: 1 }
}

fn stat(name: &str, qid: Qid, length: u64, dir: bool) -> Stat {
    Stat {
        qid,
        mode: if dir { DMDIR | DMREAD | DMWRITE } else { DMREAD },
        length: length as i64,
        name: name.as_bytes().to_vec(),
        uid: b"web".to_vec(),
        gid: b"web".to_vec(),
        muid: b"web".to_vec(),
        ..Stat::default()
    }
}

impl Handler for HttpFile {
    type Aux = ();

    fn name(&self) -> &str {
        "httpfile"
    }

    fn attach(&mut self, fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> Result<Qid> {
        fid.qid = root_qid();
        Ok(fid.qid)
    }

    fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> Result<Qid> {
        match name {
            b"body" | b"content" => {
                fid.qid = file_qid();
                Ok(fid.qid)
            }
            b"url" => {
                fid.qid = Qid { r#type: Qid::QTFILE, vers: 0, path: 3 };
                Ok(fid.qid)
            }
            b".." | b"." => Ok(fid.qid),
            _ => Err("file does not exist".into()),
        }
    }

    fn open(&mut self, fid: &mut Fid<()>, mode: u8) -> Result<(Qid, u32)> {
        if fid.qid.r#type & Qid::QTDIR != 0 && mode & 3 != r9_9p::OREAD {
            return Err("permission denied".into());
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if fid.qid.r#type & Qid::QTDIR != 0 {
            if offset != 0 {
                return Ok(0);
            }
            let s = stat(".", root_qid(), 0, true);
            let bytes = s.to_vec().ok_or("stat too large")?;
            let n = bytes.len().min(buf.len());
            buf[..n].copy_from_slice(&bytes[..n]);
            return Ok(n);
        }
        if fid.qid.path == 3 {
            let text = self.url.to_string();
            let start = (offset.max(0) as usize).min(text.len());
            let n = (text.len() - start).min(buf.len());
            buf[..n].copy_from_slice(&text.as_bytes()[start..start + n]);
            return Ok(n);
        }
        let data = self.read_at(offset.max(0) as u64, buf.len()).map_err(|e| e.to_string())?;
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }

    fn write(&mut self, _fid: &mut Fid<()>, _offset: i64, data: &[u8]) -> Result<u32> {
        self.url = Url::parse(&String::from_utf8_lossy(data)).map_err(|e| e.to_string())?;
        self.body.clear();
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<()>) -> Result<Stat> {
        Ok(if fid.qid.r#type & Qid::QTDIR != 0 {
            stat(".", root_qid(), 0, true)
        } else if fid.qid.path == 3 {
            stat("url", fid.qid, self.url.to_string().len() as u64, false)
        } else {
            let len = content_length(&self.url).unwrap_or(self.body.len() as u64);
            stat("body", fid.qid, len, false)
        })
    }
}

impl std::fmt::Display for Url {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}://{}:{}{}", self.scheme, self.host, self.port, self.path)
    }
}

#[derive(Debug, Default)]
pub struct Webfs {
    pub cache: crate::web::http::WebCache,
    pub error: Option<String>,
}

impl Webfs {
    pub fn new() -> Webfs {
        Webfs::default()
    }
}

fn webfs_file(path: u64) -> Qid {
    Qid { r#type: Qid::QTFILE, vers: 0, path }
}

impl Handler for Webfs {
    type Aux = ();

    fn name(&self) -> &str {
        "webfs"
    }

    fn attach(&mut self, fid: &mut Fid<()>, _u: &[u8], _a: &[u8]) -> Result<Qid> {
        fid.qid = root_qid();
        Ok(fid.qid)
    }

    fn walk1(&mut self, fid: &mut Fid<()>, name: &[u8]) -> Result<Qid> {
        let path = match name {
            b"url" => 3,
            b"body" | b"content" => 4,
            b"status" => 5,
            b"error" => 6,
            b"ctl" => 3,
            b".." | b"." => return Ok(fid.qid),
            _ => return Err("file does not exist".into()),
        };
        fid.qid = webfs_file(path);
        Ok(fid.qid)
    }

    fn open(&mut self, fid: &mut Fid<()>, mode: u8) -> Result<(Qid, u32)> {
        if fid.qid.r#type & Qid::QTDIR != 0 && mode & 3 != r9_9p::OREAD {
            return Err("permission denied".into());
        }
        Ok((fid.qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<()>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        if fid.qid.r#type & Qid::QTDIR != 0 {
            if offset != 0 {
                return Ok(0);
            }
            let s = stat(".", root_qid(), 0, true);
            let bytes = s.to_vec().ok_or("stat too large")?;
            let n = bytes.len().min(buf.len());
            buf[..n].copy_from_slice(&bytes[..n]);
            return Ok(n);
        }
        let text: Vec<u8> = match fid.qid.path {
            3 => self.cache.url.as_ref().map(|u| u.to_string().into_bytes()).unwrap_or_default(),
            4 => self.cache.body().to_vec(),
            5 => self
                .cache
                .response
                .as_ref()
                .map(|r| format!("{} {}\n", r.status, r.reason).into_bytes())
                .unwrap_or_default(),
            6 => self.error.clone().unwrap_or_default().into_bytes(),
            _ => Vec::new(),
        };
        let start = (offset.max(0) as usize).min(text.len());
        let n = (text.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&text[start..start + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<()>, _offset: i64, data: &[u8]) -> Result<u32> {
        if fid.qid.r#type & Qid::QTDIR != 0 {
            return Err("can't write directory".into());
        }
        let text = String::from_utf8_lossy(data);
        match self.cache.load(text.trim()) {
            Ok(()) => self.error = None,
            Err(e) => self.error = Some(e),
        }
        Ok(data.len() as u32)
    }

    fn stat(&mut self, fid: &Fid<()>) -> Result<Stat> {
        if fid.qid.r#type & Qid::QTDIR != 0 {
            return Ok(stat(".", root_qid(), 0, true));
        }
        let len = match fid.qid.path {
            3 => self.cache.url.as_ref().map(|u| u.to_string().len()).unwrap_or(0),
            4 => self.cache.body().len(),
            5 => 16,
            _ => 0,
        };
        Ok(stat("web", fid.qid, len as u64, false))
    }
}

/// httpfile.c's post and mount: `-s srvname` and `-m mtpt`, `.` when
/// neither is given, `MBEFORE`.
pub fn httpfile_post(a: &crate::cli::Args) -> postmount::Post {
    let srvname = a.value('s');
    let mtpt = a.value('m').or(if srvname.is_none() { Some(".") } else { None });
    postmount::Post::new(srvname, mtpt, postmount::MBEFORE)
}

/// webfs's: `/mnt/web` unless `-m`, posted when `-s` names a service,
/// `MREPL` (webfs/main.c).
pub fn webfs_post(a: &crate::cli::Args) -> postmount::Post {
    postmount::Post::new(a.value('s'), Some(a.value('m').unwrap_or("/mnt/web")), postmount::MREPL)
}

pub(crate) fn finish(tool: &str, outcome: Result<(), String>, stderr: &mut dyn std::io::Write) -> i32 {
    match outcome {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "{tool}: {e}");
            1
        }
    }
}

/// `httpfile [-Dd] [-c count] [-f file] [-m mtpt] [-s srvname] [-x net]
/// [-a addr] url`: the file served on a pipe, mounted `MBEFORE` on `mtpt`
/// (`.` by default) and posted as `/srv/<srvname>` when named, as
/// httpfile.c's `threadpostmountsrv`.  `-a addr` is r9's: 9P on a TCP
/// listener in the foreground.
pub fn cmd_httpfile(args: &[String], stderr: &mut dyn std::io::Write) -> i32 {
    let (child, args) = postmount::split_child(args);
    let a = match crate::cli::Args::parse(args, "acfmsx") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "httpfile: {e}");
            return 2;
        }
    };
    let Some(text) = a.operand(0) else {
        let _ = writeln!(
            stderr,
            "usage: httpfile [-Dd] [-c count] [-f file] [-m mtpt] [-s srvname] [-x net] url"
        );
        return 2;
    };
    let url = match Url::parse(text) {
        Ok(u) => u,
        Err(e) => {
            let _ = writeln!(stderr, "httpfile: {e}");
            return 2;
        }
    };
    let mut fs = HttpFile::new(url);
    if let Some(child) = child {
        let served = postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
        return finish("httpfile", served, stderr);
    }
    if let Some(addr) = a.value('a') {
        return serve_9p(addr, &mut fs, stderr);
    }
    let post = httpfile_post(&a);
    finish("httpfile", postmount::start_tool(&post, "httpfile", crate::canonical, args), stderr)
}

fn serve_9p<H: Handler>(addr: &str, handler: &mut H, stderr: &mut dyn std::io::Write) -> i32 {
    let listener = match std::net::TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "9p: bind {addr}: {e}");
            return 1;
        }
    };
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let _ = r9_9p::serve(&mut stream, handler);
    }
    0
}

pub struct Duplex<'a> {
    pub input: &'a mut dyn std::io::Read,
    pub output: &'a mut dyn std::io::Write,
}

/// A read/write view over two borrowed streams, for serving 9P on stdio.
pub fn stdio_duplex<'a>(
    input: &'a mut dyn std::io::Read,
    output: &'a mut dyn std::io::Write,
) -> Duplex<'a> {
    Duplex { input, output }
}

impl std::io::Read for Duplex<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.input.read(buf)
    }
}

impl std::io::Write for Duplex<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.output.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.output.flush()
    }
}

/// `webfs [-Dd] [-c cookies] [-m mtpt] [-s service] [-a addr]`: the web
/// cache served on a pipe, mounted `MREPL` on `/mnt/web` and posted when
/// `-s` names a service (webfs/main.c).  `-a addr` is r9's: 9P on a TCP
/// listener in the foreground.
pub fn cmd_webfs(args: &[String], stderr: &mut dyn std::io::Write) -> i32 {
    let (child, args) = postmount::split_child(args);
    let a = match crate::cli::Args::parse(args, "acms") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "webfs: {e}");
            return 2;
        }
    };
    if !a.operands.is_empty() {
        let _ = writeln!(stderr, "usage: webfs [-c cookies] [-m mtpt] [-s service]");
        return 2;
    }
    let mut fs = Webfs::new();
    if let Some(child) = child {
        let served = postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
        return finish("webfs", served, stderr);
    }
    if let Some(addr) = a.value('a') {
        return serve_9p(addr, &mut fs, stderr);
    }
    finish("webfs", postmount::start_tool(&webfs_post(&a), "webfs", crate::canonical, args), stderr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_file(body: &'static [u8]) -> std::net::SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            while let Ok((mut s, _)) = listener.accept() {
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut s, &mut buf).unwrap_or(0);
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req);
                let body = if text.contains("Range: bytes=2-4") { &body[2..5] } else { body };
                let status = if text.contains("Range:") { "206 Partial Content" } else { "200 OK" };
                let _ = std::io::Write::write_all(
                    &mut s,
                    format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n", body.len()).as_bytes(),
                );
                let _ = std::io::Write::write_all(&mut s, body);
            }
        });
        addr
    }

    #[test]
    fn httpfile_and_webfs_post_and_mount_as_the_donor() {
        let parse = |v: &[&str]| {
            let v: Vec<String> = v.iter().map(|s| s.to_string()).collect();
            crate::cli::Args::parse(&v, "acfmsx").unwrap()
        };
        let b = postmount::MBEFORE;
        assert_eq!(httpfile_post(&parse(&["u"])), postmount::Post::new(None, Some("."), b));
        assert_eq!(httpfile_post(&parse(&["-s", "h", "u"])), postmount::Post::new(Some("h"), None, b));
        assert_eq!(
            httpfile_post(&parse(&["-s", "h", "-m", "/n/h", "u"])),
            postmount::Post::new(Some("h"), Some("/n/h"), b)
        );
        let r = postmount::MREPL;
        assert_eq!(webfs_post(&parse(&[])), postmount::Post::new(None, Some("/mnt/web"), r));
        assert_eq!(
            webfs_post(&parse(&["-s", "web", "-m", "/n/web"])),
            postmount::Post::new(Some("web"), Some("/n/web"), r)
        );
    }

    #[test]
    fn ranges_are_fetched() {
        let addr = serve_file(b"0123456789");
        let url = Url::parse(&format!("http://{addr}/f")).unwrap();
        let data = fetch_range(&url, 2, 3).unwrap();
        assert_eq!(data, b"234");
    }

    #[test]
    fn the_9p_file_exposes_body_and_url() {
        let addr = serve_file(b"hello");
        let url = Url::parse(&format!("http://{addr}/f")).unwrap();
        let mut fs = HttpFile::new(url);
        let mut fid = Fid::new(1);
        fs.attach(&mut fid, b"glenda", b"").unwrap();
        fs.walk1(&mut fid, b"body").unwrap();
        fs.open(&mut fid, r9_9p::OREAD).unwrap();
        let mut buf = [0u8; 5];
        assert_eq!(fs.read(&mut fid, 0, &mut buf).unwrap(), 5);
        assert_eq!(&buf, b"hello");
        let mut urlfid = Fid::new(2);
        fs.attach(&mut urlfid, b"glenda", b"").unwrap();
        fs.walk1(&mut urlfid, b"url").unwrap();
        let mut ub = [0u8; 128];
        let n = fs.read(&mut urlfid, 0, &mut ub).unwrap();
        assert!(String::from_utf8_lossy(&ub[..n]).starts_with("http://"));
    }

    #[test]
    fn webfs_caches_the_fetch() {
        let addr = serve_file(b"cached");
        let url = format!("http://{addr}/f");
        let mut fs = Webfs::new();
        let mut ctl = Fid::new(1);
        fs.attach(&mut ctl, b"glenda", b"").unwrap();
        fs.walk1(&mut ctl, b"ctl").unwrap();
        fs.write(&mut ctl, 0, url.as_bytes()).unwrap();
        let mut body = Fid::new(2);
        fs.attach(&mut body, b"glenda", b"").unwrap();
        fs.walk1(&mut body, b"body").unwrap();
        let mut buf = [0u8; 16];
        let n = fs.read(&mut body, 0, &mut buf).unwrap();
        assert_eq!(&buf[..n], b"cached");
    }
}
