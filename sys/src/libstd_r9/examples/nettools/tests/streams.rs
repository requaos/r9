//! Host integration pins for the session framing and the loopback
//! services: AAN replay, listen/udpecho/TFTP, and hget/httpd/webfs.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::time::Duration;

use nettools::remote::aan::{Frame, Kind, Session};
use nettools::remote::listen::{Service, bind, serve};
use nettools::web::fs::Webfs;
use nettools::web::ftp::{serve_tftp_socket, Tftp};
use nettools::web::http::{Url, connect, fetch, serve_connection};
use r9_9p::{Fid, Handler, OREAD};

#[test]
fn aan_replays_the_unacked_frames_after_reconnect() {
    let mut sender = Session::new(42);
    let a = sender.data(b"one");
    let b = sender.data(b"two");
    let c = sender.data(b"three");
    sender.acked(a.seq);
    let frames = sender.reconnect();
    assert_eq!(frames[0].kind, Kind::Hello);
    assert_eq!(frames.len(), 3);
    assert_eq!(Frame::decode(&frames[1].encode()).unwrap(), Frame { kind: Kind::Replay, ..b });
    assert_eq!(Frame::decode(&frames[2].encode()).unwrap(), Frame { kind: Kind::Replay, ..c });

    let mut receiver = Session::new(42);
    for frame in &frames[1..] {
        assert!(receiver.receive(frame).is_some());
    }
    assert_eq!(receiver.delivered(&frames[1]), None);
    assert_eq!(receiver.delivered(&frames[2]), None);
}

#[test]
fn listen1_echoes_over_loopback_tcp() {
    let listener = bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || serve(listener, Service::Echo, Some(1)).unwrap());
    let mut client = TcpStream::connect(addr).unwrap();
    client.write_all(b"ping through listen1").unwrap();
    let mut buf = [0u8; 20];
    client.read_exact(&mut buf).unwrap();
    assert_eq!(&buf, b"ping through listen1");
    drop(client);
    server.join().unwrap();
}

#[test]
fn udpecho_returns_the_datagram() {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    let server = std::thread::spawn(move || nettools::ip::icmp::echo_socket(sock, Some(1)).unwrap());
    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    client.send_to(b"udp echo", addr).unwrap();
    let mut buf = [0u8; 32];
    let (n, from) = client.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..n], b"udp echo");
    assert_eq!(from.port(), addr.port());
    server.join().unwrap();
}

#[test]
fn tftpd_serves_an_rrq_over_loopback() {
    let dir = std::env::temp_dir().join(format!("nettools-it-tftp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("blob"), vec![0x5a; 700]).unwrap();
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = sock.local_addr().unwrap();
    let root = dir.clone();
    let server = std::thread::spawn(move || serve_tftp_socket(sock, &root, true).unwrap());

    let client = UdpSocket::bind("127.0.0.1:0").unwrap();
    client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let rrq = Tftp::Rrq { file: "blob".into(), mode: "octet".into(), options: Vec::new() };
    client.send_to(&rrq.encode(), addr).unwrap();
    let mut out = Vec::new();
    let mut expected = 1u16;
    loop {
        let mut buf = [0u8; 1024];
        let (n, from) = client.recv_from(&mut buf).unwrap();
        match Tftp::decode(&buf[..n]) {
            Some(Tftp::Data { block, data }) if block == expected => {
                out.extend_from_slice(&data);
                client.send_to(&Tftp::Ack { block }.encode(), from).unwrap();
                if data.len() < 512 {
                    break;
                }
                expected += 1;
            }
            other => panic!("unexpected TFTP packet: {other:?}"),
        }
    }
    server.join().unwrap();
    assert_eq!(out, vec![0x5a; 700]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hget_httpd_and_webfs_round_trip_on_loopback() {
    let dir = std::env::temp_dir().join(format!("nettools-it-web-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hello.txt"), b"loopback http body").unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let root = dir.clone();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            serve_connection(&mut stream, &root);
        }
    });

    let url = Url::parse(&format!("http://{addr}/hello.txt")).unwrap();
    let mut stream = connect(&url).unwrap();
    let response = fetch(&mut stream, &url, "GET", &[]).unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"loopback http body");

    let out = dir.join("hget.out");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let code = nettools::web::http::cmd_hget(
        &["-o".into(), out.display().to_string(), url.to_string()],
        &mut stdout,
        &mut stderr,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&stderr));
    assert_eq!(std::fs::read(&out).unwrap(), b"loopback http body");

    let mut fs = Webfs::new();
    let mut ctl = Fid::new(1);
    fs.attach(&mut ctl, b"glenda", b"").unwrap();
    fs.walk1(&mut ctl, b"ctl").unwrap();
    fs.write(&mut ctl, 0, url.to_string().as_bytes()).unwrap();
    let mut body = Fid::new(2);
    fs.attach(&mut body, b"glenda", b"").unwrap();
    fs.walk1(&mut body, b"body").unwrap();
    fs.open(&mut body, OREAD).unwrap();
    let mut buf = [0u8; 64];
    let n = fs.read(&mut body, 0, &mut buf).unwrap();
    assert_eq!(&buf[..n], b"loopback http body");

    let _ = std::fs::remove_dir_all(&dir);
}
