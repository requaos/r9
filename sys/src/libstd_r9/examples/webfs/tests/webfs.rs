//! Loopback HTTP/1.1 and 9P2000 conversations through the real handler.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use r9_9p::client::Client;
use r9_9p::{ORDWR, OREAD, OWRITE};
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
