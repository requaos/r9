//! Loopback HTTP/1.1 and 9P2000 conversations through the real handler.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use r9_9p::client::Client;
use r9_9p::{
    COMPOUND_OK, Exts, FID_CURRENT, Msg, NOFID, NOTAG, ORDWR, OREAD, OWRITE, STREAM_CREDIT,
    STREAM_DATA, STREAM_FIN, STREAM_OPEN_READ, VERSION_EXTENDED, decode_ext_msg, encode_ext_msg,
    serve,
};
use webfs::WebFs;

struct HttpServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Vec<u8>>>>,
    thread: Option<JoinHandle<()>>,
}

impl HttpServer {
    fn start<F>(connections: usize, handler: F) -> HttpServer
    where
        F: Fn(usize, &[u8]) -> Vec<u8> + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&requests);
        let thread = thread::spawn(move || {
            for index in 0..connections {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let request = read_request(&mut stream);
                captured.lock().unwrap().push(request.clone());
                let response = handler(index, &request);
                stream.write_all(&response).unwrap();
                stream.flush().unwrap();
            }
        });
        HttpServer { addr, requests, thread: Some(thread) }
    }

    fn join(mut self) -> Vec<Vec<u8>> {
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        self.requests.lock().unwrap().clone()
    }
}

fn read_request(stream: &mut TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head_end = pos + 4;
            let head = String::from_utf8_lossy(&buf[..pos]).into_owned();
            let mut content_length = 0usize;
            for line in head.lines() {
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
            }
            while buf.len() < head_end + content_length {
                let n = stream.read(&mut tmp).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&tmp[..n]);
            }
            return buf;
        }
        let n = stream.read(&mut tmp).unwrap_or(0);
        if n == 0 {
            return buf;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn start_webfs(user_agent: Option<&str>) -> (Client<TcpStream>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let mut fs = WebFs::new(user_agent);
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = r9_9p::serve(&mut stream, &mut fs);
    });
    let stream = TcpStream::connect(addr).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut client = Client::new(stream);
    client.version(8192, "9P2000").unwrap();
    client.attach(1, "glenda", "").unwrap();
    (client, server)
}

fn clone_open(client: &mut Client<TcpStream>, fid: u32) -> String {
    client.walk(1, fid, &["clone"]).unwrap();
    client.open(fid, ORDWR).unwrap();
    let id = client.read(fid, 0, 64).unwrap();
    String::from_utf8(id).unwrap().trim().to_string()
}

fn read_file(client: &mut Client<TcpStream>, fid: u32, names: &[&str]) -> Vec<u8> {
    client.walk(1, fid, names).unwrap();
    client.open(fid, OREAD).unwrap();
    let mut out = Vec::new();
    let mut offset = 0i64;
    loop {
        let chunk = client.read(fid, offset, 4096).unwrap();
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as i64;
        out.extend_from_slice(&chunk);
        if out.len() > 1 << 20 {
            break;
        }
    }
    out
}

fn body_of(request: &[u8]) -> Vec<u8> {
    let pos = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    request[pos + 4..].to_vec()
}

fn request_text(request: &[u8]) -> String {
    String::from_utf8_lossy(request).into_owned()
}

#[test]
fn get_with_content_length_through_real_9p_handler() {
    let server = HttpServer::start(1, |_, _| {
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nLocation: /ignored\r\nContent-Length: 11\r\n\r\nhello world".to_vec()
    });
    let url = format!("http://{}/hello", server.addr);
    let (mut client, server_9p) = start_webfs(Some("test-agent"));

    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    client.write(2, 0, format!("url {url}\n").as_bytes()).unwrap();

    let host = read_file(&mut client, 3, &["0", "parsed", "host"]);
    assert_eq!(host, b"127.0.0.1\n");
    let parsed = read_file(&mut client, 4, &["0", "parsed", "url"]);
    assert_eq!(String::from_utf8(parsed).unwrap(), format!("{url}\n"));
    let port = read_file(&mut client, 5, &["0", "parsed", "port"]);
    assert_eq!(String::from_utf8(port).unwrap(), format!("{}\n", server.addr.port()));
    let path = read_file(&mut client, 6, &["0", "parsed", "path"]);
    assert_eq!(path, b"/hello\n");

    client.walk(1, 7, &["0", "body"]).unwrap();
    client.open(7, OREAD).unwrap();
    let head = client.read(7, 0, 5).unwrap();
    assert_eq!(head, b"hello");
    let tail = client.read(7, 6, 4096).unwrap();
    assert_eq!(tail, b"world");

    let contenttype = read_file(&mut client, 8, &["0", "contenttype"]);
    assert_eq!(contenttype, b"text/plain\n");
    let status = read_file(&mut client, 9, &["0", "status"]);
    assert_eq!(status, b"200 OK\n");
    let location = read_file(&mut client, 10, &["0", "location"]);
    assert_eq!(location, b"/ignored\n");

    let server_addr = server.addr;
    let requests = server.join();
    let text = request_text(&requests[0]);
    assert!(text.starts_with("GET /hello HTTP/1.1\r\n"), "{text}");
    assert!(text.contains(&format!("Host: {server_addr}\r\n")), "{text}");
    assert!(text.contains("User-Agent: test-agent\r\n"), "{text}");

    drop(client);
    server_9p.join().unwrap();
}

#[test]
fn get_with_transfer_encoding_chunked() {
    let server = HttpServer::start(1, |_, _| {
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n".to_vec()
    });
    let (mut client, server_9p) = start_webfs(None);
    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    client
        .write(2, 0, format!("url http://{}/chunked\n", server.addr).as_bytes())
        .unwrap();
    let body = read_file(&mut client, 3, &["0", "body"]);
    assert_eq!(body, b"hello world");
    server.join();
    drop(client);
    server_9p.join().unwrap();
}

#[test]
fn follows_302_redirects_with_relative_and_absolute_locations() {
    let server = HttpServer::start(3, |index, _| match index {
        0 => b"HTTP/1.1 302 Found\r\nContent-Type: text/plain\r\nLocation: next\r\nContent-Length: 0\r\n\r\n".to_vec(),
        1 => b"HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\n\r\n".to_vec(),
        _ => b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 4\r\n\r\ndone".to_vec(),
    });
    let (mut client, server_9p) = start_webfs(None);
    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    client.write(2, 0, format!("url http://{}/start\n", server.addr).as_bytes()).unwrap();
    let body = read_file(&mut client, 3, &["0", "body"]);
    assert_eq!(body, b"done");
    let requests = server.join();
    let lines: Vec<String> = requests
        .iter()
        .map(|r| request_text(r).lines().next().unwrap_or("").to_string())
        .collect();
    assert_eq!(
        lines,
        [
            "GET /start HTTP/1.1",
            "GET /next HTTP/1.1",
            "GET /final HTTP/1.1"
        ]
    );
    drop(client);
    server_9p.join().unwrap();
}

#[test]
fn redirect_loop_beyond_ten_fails_closed() {
    let server = HttpServer::start(11, |_, _| {
        b"HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n".to_vec()
    });
    let (mut client, server_9p) = start_webfs(None);
    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    client
        .write(2, 0, format!("url http://{}/loop\n", server.addr).as_bytes())
        .unwrap();
    client.walk(1, 3, &["0", "body"]).unwrap();
    client.open(3, OREAD).unwrap();
    let err = client.read(3, 0, 4096).unwrap_err();
    let message = err.to_string();
    assert!(message.contains("redirect"), "{message}");
    let requests = server.join();
    assert_eq!(requests.len(), 11);
    drop(client);
    server_9p.join().unwrap();
}

#[test]
fn post_via_postbody_sends_buffered_body_and_headers() {
    let server = HttpServer::start(1, |_, _| {
        b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\nok".to_vec()
    });
    let (mut client, server_9p) = start_webfs(Some("post-agent"));
    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    let commands = format!(
        "url http://{}/submit\nrequest POST\ncontenttype application/x-www-form-urlencoded\nheaders X-Test: yes\n",
        server.addr
    );
    client.write(2, 0, commands.as_bytes()).unwrap();

    client.walk(1, 3, &["0", "postbody"]).unwrap();
    client.open(3, OWRITE).unwrap();
    client.write(3, 0, b"a=1&b=2").unwrap();

    let body = read_file(&mut client, 4, &["0", "body"]);
    assert_eq!(body, b"ok");
    let requests = server.join();
    let request = &requests[0];
    let text = request_text(request);
    assert!(text.starts_with("POST /submit HTTP/1.1\r\n"), "{text}");
    assert!(text.contains("Content-Length: 7\r\n"), "{text}");
    assert!(text.contains("Content-Type: application/x-www-form-urlencoded\r\n"), "{text}");
    assert!(text.contains("X-Test: yes\r\n"), "{text}");
    assert!(text.contains("User-Agent: post-agent\r\n"), "{text}");
    assert_eq!(body_of(request), b"a=1&b=2");
    drop(client);
    server_9p.join().unwrap();
}

#[test]
fn baseurl_resolves_relative_url_and_parsed_fields() {
    let server = HttpServer::start(1, |_, _| {
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi".to_vec()
    });
    let (mut client, server_9p) = start_webfs(None);
    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    let commands = format!(
        "baseurl http://{}/dir/page.html\nurl sub?q=1#frag\n",
        server.addr
    );
    client.write(2, 0, commands.as_bytes()).unwrap();
    let parsed = read_file(&mut client, 3, &["0", "parsed", "url"]);
    assert_eq!(
        String::from_utf8(parsed).unwrap(),
        format!("http://{}/dir/sub?q=1#frag\n", server.addr)
    );
    let query = read_file(&mut client, 4, &["0", "parsed", "query"]);
    assert_eq!(query, b"q=1\n");
    let fragment = read_file(&mut client, 5, &["0", "parsed", "fragment"]);
    assert_eq!(fragment, b"frag\n");
    let body = read_file(&mut client, 6, &["0", "body"]);
    assert_eq!(body, b"hi");
    let requests = server.join();
    assert!(request_text(&requests[0]).starts_with("GET /dir/sub?q=1 HTTP/1.1\r\n"));
    drop(client);
    server_9p.join().unwrap();
}

#[test]
fn https_without_tls_and_crlf_injection_fail_closed() {
    let (mut client, server_9p) = start_webfs(None);
    let id = clone_open(&mut client, 2);
    assert_eq!(id, "0");
    client.write(2, 0, b"url https://example.com/path\n").unwrap();
    client.walk(1, 3, &["0", "body"]).unwrap();
    client.open(3, OREAD).unwrap();
    let err = client.read(3, 0, 4096).unwrap_err().to_string();
    assert!(err.contains("webfs: tls not configured"), "{err}");

    let err = client.write(2, 0, b"url http://example.com/a\rX-Evil: 1\n").unwrap_err();
    assert!(err.to_string().contains("CRLF") || err.to_string().contains("invalid"), "{err}");
    let err = client
        .write(2, 0, b"headers X-Test: ok\rInjected: yes\n")
        .unwrap_err();
    assert!(err.to_string().contains("CRLF") || err.to_string().contains("invalid"), "{err}");
    drop(client);
    server_9p.join().unwrap();
}

#[derive(Default)]
struct Duplex {
    inbox: Vec<u8>,
    at: usize,
    outbox: Vec<u8>,
}

impl Read for Duplex {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.inbox.len() - self.at);
        buf[..n].copy_from_slice(&self.inbox[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

impl Write for Duplex {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.outbox.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn classic(msg: &Msg) -> Vec<u8> {
    msg.to_vec().expect("classic message encodes")
}

fn extended(msg: &Msg, exts: &Exts) -> Vec<u8> {
    encode_ext_msg(msg, exts).expect("extended message encodes")
}

fn walk(tag: u16, fid: u32, newfid: u32, names: &[&str]) -> Msg {
    Msg::Twalk {
        tag,
        fid,
        newfid,
        wname: names.iter().map(|name| name.as_bytes().to_vec()).collect(),
    }
}

fn stream_msg(
    tag: u16,
    fid: u32,
    stream_id: u32,
    offset: u64,
    count: u32,
    flags: u16,
) -> Msg {
    Msg::Tstream {
        tag,
        fid_handle: (fid as u64).to_le_bytes(),
        stream_id,
        offset,
        count,
        flags,
        data: Vec::new(),
    }
}

fn compound(tag: u16, ops: &[Msg]) -> Msg {
    let mut op_stream = Vec::new();
    for op in ops {
        op_stream.extend_from_slice(&classic(op));
    }
    Msg::Tcompound { tag, num_ops: ops.len() as u16, op_stream }
}

fn compound_ops(path: &[&str], read_tag: u16) -> Vec<Msg> {
    vec![
        walk(read_tag - 4, 1, FID_CURRENT, path),
        Msg::Tstat { tag: read_tag - 3, fid: FID_CURRENT },
        Msg::Topen { tag: read_tag - 2, fid: FID_CURRENT, mode: OREAD },
        Msg::Tread { tag: read_tag - 1, fid: FID_CURRENT, offset: 0, count: 4096 },
        Msg::Tclunk { tag: read_tag, fid: FID_CURRENT },
    ]
}

fn compound_results(reply: &Msg) -> Vec<Msg> {
    match reply {
        Msg::Rcompound { num_completed, status, result_stream, .. } => {
            assert_eq!(*status, COMPOUND_OK);
            let mut results = Vec::new();
            let mut rest = result_stream.as_slice();
            while !rest.is_empty() {
                let (msg, took) = Msg::decode(rest).expect("compound result decodes");
                results.push(msg);
                rest = &rest[took..];
            }
            assert_eq!(results.len() as u16, *num_completed);
            results
        }
        other => panic!("expected Rcompound, got {other:?}"),
    }
}

fn decode_extended_replies(outbox: &[u8]) -> Vec<(Msg, Exts)> {
    let mut replies = Vec::new();
    let mut rest = outbox;
    let mut first = true;
    while !rest.is_empty() {
        let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
        let frame = &rest[..size];
        if first {
            let (msg, took) = Msg::decode(frame).expect("classic version reply decodes");
            assert_eq!(took, size);
            replies.push((msg, Exts::default()));
        } else {
            let (msg, ext) = decode_ext_msg(frame).expect("extended reply decodes");
            replies.push((msg, ext.exts));
        }
        first = false;
        rest = &rest[size..];
    }
    replies
}

fn credit(exts: &Exts) -> u32 {
    exts.stream_prio.expect("stream priority TLV") & 0x3fff_ffff
}

fn volatility_class(exts: &Exts) -> u8 {
    exts.qid_volatility.expect("qid volatility TLV").class
}

#[test]
fn extended_tversion_streams_body_and_compounds_ctl_parsed_headers() {
    let body = b"hello streamed body";
    let server = HttpServer::start(1, |_, _| {
        let mut response = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nLocation: /ignored\r\nContent-Length: 19\r\n\r\n".to_vec();
        response.extend_from_slice(body);
        response
    });
    let addr = server.addr;
    let mut input = Vec::new();
    input.extend_from_slice(&classic(&Msg::Tversion {
        tag: NOTAG,
        msize: 64 * 1024,
        version: VERSION_EXTENDED.to_vec(),
    }));
    input.extend_from_slice(&extended(
        &Msg::Tattach {
            tag: 1,
            fid: 1,
            afid: NOFID,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        },
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &walk(2, 1, 2, &["clone"]),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Topen { tag: 3, fid: 2, mode: ORDWR },
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Tread { tag: 4, fid: 2, offset: 0, count: 64 },
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Twrite { tag: 5, fid: 2, offset: 0, data: format!("url http://{addr}/hello\n").into_bytes() },
        &Exts::default(),
    ));

    input.extend_from_slice(&extended(
        &compound(10, &compound_ops(&["ctl"], 14)),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &compound(20, &compound_ops(&["0", "parsed"], 24)),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &compound(30, &compound_ops(&["0", "parsed", "host"], 34)),
        &Exts::default(),
    ));

    input.extend_from_slice(&extended(
        &walk(40, 1, 7, &["0", "body"]),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Topen { tag: 41, fid: 7, mode: OREAD },
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(42, 7, 5, 0, 0, STREAM_OPEN_READ),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(43, 7, 5, 0, 5, STREAM_OPEN_READ | STREAM_DATA),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(44, 7, 5, 5, 3, STREAM_DATA),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(45, 7, 5, 8, 4096, STREAM_DATA),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(46, 7, 5, 0, 0, STREAM_CREDIT),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &stream_msg(47, 7, 5, 0, 0, STREAM_FIN),
        &Exts::default(),
    ));
    // Classic Tread fallback on the same response body fid.
    input.extend_from_slice(&extended(
        &Msg::Tread { tag: 48, fid: 7, offset: 6, count: 4 },
        &Exts::default(),
    ));

    input.extend_from_slice(&extended(
        &compound(50, &compound_ops(&["0", "status"], 54)),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &compound(60, &compound_ops(&["0", "contenttype"], 64)),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &walk(70, 1, 8, &["0", "parsed", "host"]),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Topen { tag: 71, fid: 8, mode: OREAD },
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &walk(72, 1, 9, &["0", "status"]),
        &Exts::default(),
    ));
    input.extend_from_slice(&extended(
        &Msg::Topen { tag: 73, fid: 9, mode: OREAD },
        &Exts::default(),
    ));

    let mut conn = Duplex { inbox: input, ..Duplex::default() };
    let mut fs = WebFs::new(Some("test-agent"));
    serve(&mut conn, &mut fs).expect("extended conversation completes");
    let replies = decode_extended_replies(&conn.outbox);
    let mut iter = replies.into_iter();

    let (version, _) = iter.next().unwrap();
    assert!(matches!(
        version,
        Msg::Rversion { version, .. } if version == VERSION_EXTENDED
    ));

    let (attach, attach_exts) = iter.next().unwrap();
    assert!(matches!(attach, Msg::Rattach { .. }));
    assert_eq!(volatility_class(&attach_exts), 0x80);
    assert!(attach_exts.stream_prio.is_none());

    let (clone_walk, clone_walk_exts) = iter.next().unwrap();
    assert!(matches!(clone_walk, Msg::Rwalk { .. }));
    assert_eq!(volatility_class(&clone_walk_exts), 0x80);
    assert!(clone_walk_exts.stream_prio.is_none());

    let (clone_open, clone_open_exts) = iter.next().unwrap();
    assert!(matches!(clone_open, Msg::Ropen { .. }));
    assert_eq!(volatility_class(&clone_open_exts), 0x80);
    assert!(clone_open_exts.stream_prio.is_none());

    let (id_reply, _) = iter.next().unwrap();
    assert!(matches!(id_reply, Msg::Rread { data, .. } if data == b"0\n"));
    let (write_reply, _) = iter.next().unwrap();
    assert!(matches!(write_reply, Msg::Rwrite { count, .. } if count > 0));

    let (ctl_compound, _) = iter.next().unwrap();
    let ctl_results = compound_results(&ctl_compound);
    match &ctl_results[1] {
        Msg::Rstat { stat, .. } => {
            let (record, _) = r9_9p::Stat::decode(stat).unwrap();
            assert_eq!(record.name, b"ctl");
        }
        other => panic!("expected Rstat ctl, got {other:?}"),
    }
    assert!(matches!(&ctl_results[3], Msg::Rread { data, .. } if data == b"webfs 1\n"));

    let (parsed_compound, _) = iter.next().unwrap();
    let parsed_results = compound_results(&parsed_compound);
    match &parsed_results[1] {
        Msg::Rstat { stat, .. } => {
            let (record, _) = r9_9p::Stat::decode(stat).unwrap();
            assert_eq!(record.name, b"parsed");
            assert!(record.qid.is_dir());
        }
        other => panic!("expected Rstat parsed, got {other:?}"),
    }
    match &parsed_results[3] {
        Msg::Rread { data, .. } => {
            let mut rest = data.as_slice();
            let mut names = Vec::new();
            while !rest.is_empty() {
                let (record, took) = r9_9p::Stat::decode(rest).expect("parsed entry decodes");
                names.push(String::from_utf8_lossy(&record.name).into_owned());
                rest = &rest[took..];
            }
            assert_eq!(
                names,
                ["url", "scheme", "host", "port", "path", "query", "fragment"]
            );
        }
        other => panic!("expected Rread parsed listing, got {other:?}"),
    }

    let (field_compound, _) = iter.next().unwrap();
    let field_results = compound_results(&field_compound);
    assert!(matches!(
        &field_results[3],
        Msg::Rread { data, .. } if data == b"127.0.0.1\n"
    ));

    let (body_walk, body_walk_exts) = iter.next().unwrap();
    assert!(matches!(body_walk, Msg::Rwalk { .. }));
    assert_eq!(volatility_class(&body_walk_exts), 0x80);
    assert!(body_walk_exts.stream_prio.is_some());

    let (body_open, body_open_exts) = iter.next().unwrap();
    assert!(matches!(body_open, Msg::Ropen { .. }));
    assert_eq!(volatility_class(&body_open_exts), 0x80);
    assert!(body_open_exts.stream_prio.is_some());
    assert_eq!(body_open_exts.qid_volatility.unwrap().granted_mode, 1);

    let (stream_open, stream_open_exts) = iter.next().unwrap();
    match stream_open {
        Msg::Rstream { stream_id, chunk_seq, data, .. } => {
            assert_eq!((stream_id, chunk_seq), (5, 0));
            assert!(data.is_empty());
        }
        other => panic!("expected Rstream open, got {other:?}"),
    }
    assert_eq!(credit(&stream_open_exts), 64 * 1024);
    assert_eq!(volatility_class(&stream_open_exts), 0x80);

    let (first_chunk, first_exts) = iter.next().unwrap();
    assert!(matches!(
        first_chunk,
        Msg::Rstream { data, .. } if data == b"hello"
    ));
    assert_eq!(credit(&first_exts), 64 * 1024 - 5);
    assert_eq!(volatility_class(&first_exts), 0x80);

    let (middle_chunk, middle_exts) = iter.next().unwrap();
    assert!(matches!(
        middle_chunk,
        Msg::Rstream { chunk_seq, data, .. } if chunk_seq == 8 && data == b" st"
    ));
    assert_eq!(credit(&middle_exts), 64 * 1024 - 8);

    let (last_chunk, last_exts) = iter.next().unwrap();
    assert!(matches!(
        last_chunk,
        Msg::Rstream { chunk_seq, data, .. }
            if chunk_seq == 19 && data == &body[8..]
    ));
    assert_eq!(credit(&last_exts), 64 * 1024 - 19);

    let (credit_reply, credit_exts) = iter.next().unwrap();
    assert!(matches!(credit_reply, Msg::Rstream { data, .. } if data.is_empty()));
    assert_eq!(credit(&credit_exts), 64 * 1024);

    let (fin, _) = iter.next().unwrap();
    assert!(matches!(fin, Msg::Rstream { data, .. } if data.is_empty()));

    let (fallback, _) = iter.next().unwrap();
    assert!(matches!(fallback, Msg::Rread { data, .. } if data == b"stre"));

    let (status_compound, _) = iter.next().unwrap();
    let status_results = compound_results(&status_compound);
    assert!(matches!(
        &status_results[3],
        Msg::Rread { data, .. } if data == b"200 OK\n"
    ));

    let (contenttype_compound, _) = iter.next().unwrap();
    let contenttype_results = compound_results(&contenttype_compound);
    assert!(matches!(
        &contenttype_results[3],
        Msg::Rread { data, .. } if data == b"text/plain\n"
    ));

    let (parsed_walk, parsed_walk_exts) = iter.next().unwrap();
    assert!(matches!(parsed_walk, Msg::Rwalk { .. }));
    assert_eq!(volatility_class(&parsed_walk_exts), 0x80);
    assert!(parsed_walk_exts.stream_prio.is_none());
    let (parsed_open, parsed_open_exts) = iter.next().unwrap();
    assert!(matches!(parsed_open, Msg::Ropen { .. }));
    assert_eq!(volatility_class(&parsed_open_exts), 0x80);

    let (status_walk, status_walk_exts) = iter.next().unwrap();
    assert!(matches!(status_walk, Msg::Rwalk { .. }));
    assert_eq!(volatility_class(&status_walk_exts), 0x80);
    assert!(status_walk_exts.stream_prio.is_none());
    let (status_open, status_open_exts) = iter.next().unwrap();
    assert!(matches!(status_open, Msg::Ropen { .. }));
    assert_eq!(volatility_class(&status_open_exts), 0x80);
    assert!(status_open_exts.stream_prio.is_none());

    assert!(iter.next().is_none());

    server.join();
}
