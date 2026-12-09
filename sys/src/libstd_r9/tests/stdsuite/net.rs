//! `std::net`: the kernel's conversations (plan 09-12) over the loopback
//! the gate addresses.  What has no verb on the kernel is refused as
//! `Unsupported` — never accepted, never ignored — and is pinned here.

use std::io::{Read, Write};
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs,
    UdpSocket,
};
use std::thread;
use std::time::Duration;

/// One echo server on `listener`: one connection taken, every byte read
/// sent back until the peer closes.
fn echoing(listener: TcpListener) -> SocketAddr {
    let address = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buffer = [0u8; 4096];
        loop {
            let Ok(got) = stream.read(&mut buffer) else { return };
            if got == 0 {
                return;
            }
            if stream.write_all(&buffer[..got]).is_err() {
                return;
            }
        }
    });
    address
}

/// TCP over the loopback, IPv4: a listener and a client in this one
/// process, bytes each way, and each side's address the other's mirror.
#[test]
fn tcp_echoes_over_the_loopback_ipv4() {
    let at = echoing(TcpListener::bind("127.0.0.1:0").unwrap());
    let mut stream = TcpStream::connect(at).unwrap();
    stream.write_all(b"hello").unwrap();
    let mut back = [0u8; 5];
    stream.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"hello");
    assert_eq!(stream.peer_addr().unwrap(), at);
    assert_eq!(stream.local_addr().unwrap().ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
}

/// The same over IPv6: the loopback is `::1`.
#[test]
fn tcp_echoes_over_the_loopback_ipv6() {
    let at = echoing(TcpListener::bind("[::1]:0").unwrap());
    let mut stream = TcpStream::connect(at).unwrap();
    stream.write_all(b"hello").unwrap();
    let mut back = [0u8; 5];
    stream.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"hello");
    assert_eq!(stream.local_addr().unwrap().ip(), IpAddr::V6(Ipv6Addr::LOCALHOST));
}

/// A write larger than the kernel's send buffer waits for the peer, and
/// what comes back is read whole: 64 KiB each way through an echo, the
/// client's own reading done by a thread (nettest measures the write
/// that blocks; this is the same bytes, through the std's own reader).
#[test]
fn a_write_past_the_send_buffer_is_drained_and_echoed_whole() {
    let at = echoing(TcpListener::bind("127.0.0.1:0").unwrap());
    let mut stream = TcpStream::connect(at).unwrap();
    let bytes: Vec<u8> = (0..64 * 1024u32).map(|n| n as u8).collect();
    let mut reader = stream.try_clone().unwrap();
    let through = thread::spawn(move || {
        let mut got = Vec::new();
        reader.read_to_end(&mut got).unwrap();
        got
    });
    stream.write_all(&bytes).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    drop(stream);
    assert_eq!(through.join().unwrap(), bytes);
}

/// `shutdown(Write)` is the peer's end of file, and the bytes before it
/// all arrived.
#[test]
fn a_shutdown_of_the_write_side_is_the_peer_s_end_of_file() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut got = Vec::new();
        stream.read_to_end(&mut got).unwrap();
        got
    });
    let mut stream = TcpStream::connect(at).unwrap();
    stream.write_all(b"first ").unwrap();
    stream.write_all(b"second").unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    assert_eq!(server.join().unwrap(), b"first second");
}

/// A listener takes two connections in turn.
#[test]
fn a_listener_takes_two_connections_in_turn() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        (0..2)
            .map(|_| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = [0u8; 2];
                stream.read_exact(&mut line).unwrap();
                line
            })
            .collect::<Vec<_>>()
    });
    for _ in 0..2 {
        let mut stream = TcpStream::connect(at).unwrap();
        stream.write_all(b"hi").unwrap();
        drop(stream);
    }
    assert_eq!(server.join().unwrap(), [[b'h', b'i'], [b'h', b'i']]);
}

/// A port nobody announces: the connect is refused, in the kind.
#[test]
fn a_connect_to_a_port_nobody_announces_is_refused() {
    let at = {
        let held = TcpListener::bind("127.0.0.1:0").unwrap();
        held.local_addr().unwrap()
    };
    let err = TcpStream::connect(at).expect_err("a connect nobody announced was answered");
    println!("a port nobody announces: {err} (kind {:?})", err.kind());
    assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused, "{err}");
}

/// A second listener on a port the first holds is refused.
#[test]
fn a_port_held_by_a_listener_is_not_announced_again() {
    let held = TcpListener::bind("127.0.0.1:0").unwrap();
    let err =
        TcpListener::bind(held.local_addr().unwrap()).expect_err("a second listener was admitted");
    assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse, "a port announced twice: {err}");
}

/// UDP over the loopback, IPv4: a datagram and its sender's address.
#[test]
fn udp_carries_a_datagram_and_names_its_sender_ipv4() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    sender.send_to(b"datagram", receiver.local_addr().unwrap()).unwrap();
    let mut buffer = [0u8; 16];
    let (got, from) = receiver.recv_from(&mut buffer).unwrap();
    assert_eq!(&buffer[..got], b"datagram");
    assert_eq!(from, sender.local_addr().unwrap());
}

/// UDP over IPv6 too, and the receiver's reply finds the sender at the
/// address it was told.
#[test]
fn udp_carries_a_datagram_and_its_reply_ipv6() {
    let receiver = UdpSocket::bind("[::1]:0").unwrap();
    let sender = UdpSocket::bind("[::1]:0").unwrap();
    sender.send_to(b"ask", receiver.local_addr().unwrap()).unwrap();
    let mut buffer = [0u8; 16];
    let (got, from) = receiver.recv_from(&mut buffer).unwrap();
    assert_eq!(&buffer[..got], b"ask");
    receiver.send_to(b"answer", from).unwrap();
    let mut reply = [0u8; 16];
    let (got, _) = sender.recv_from(&mut reply).unwrap();
    assert_eq!(&reply[..got], b"answer");
}

/// Addresses parse, and answer their fields.
#[test]
fn addresses_parse_and_answer_their_fields() {
    let v4: SocketAddr = "127.0.0.1:8080".parse().unwrap();
    assert!(v4.is_ipv4());
    assert_eq!((v4.ip(), v4.port()), (IpAddr::V4(Ipv4Addr::LOCALHOST), 8080));
    let v6: SocketAddr = "[::1]:9".parse().unwrap();
    assert!(v6.is_ipv6());
    assert_eq!(v6.port(), 9);
    assert_eq!("127.0.0.1".parse::<IpAddr>().unwrap(), IpAddr::V4(Ipv4Addr::LOCALHOST));
    assert!("256.0.0.1".parse::<IpAddr>().is_err());
}

/// A refusal, read: it is `Unsupported`, with the kernel's reason.
fn refused<T: std::fmt::Debug>(what: &str, answer: std::io::Result<T>) {
    let err = answer.expect_err(what);
    println!("{what}: {err} (kind {:?})", err.kind());
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported, "{what}: {err}");
}

/// A literal address is asked of nothing: `(ip, port)` resolves to itself
/// — the kernel has no resolver.
#[test]
fn a_literal_address_is_its_own_answer() {
    let asked: Vec<SocketAddr> = ("127.0.0.1", 80u16).to_socket_addrs().unwrap().collect();
    assert_eq!(asked, [SocketAddr::from((Ipv4Addr::LOCALHOST, 80))]);
}

/// Not built in the kernel, pinned (plan 09-12, plan 09-13's record):
/// there is no non-blocking mode (no mode and no poll), no timeout, no
/// peek — each is refused `Unsupported`, with the reason in the message,
/// never accepted and never ignored.
#[test]
fn not_built_the_options_the_kernel_has_no_verb_for_are_refused_unsupported() {
    let at = echoing(TcpListener::bind("127.0.0.1:0").unwrap());
    let stream = TcpStream::connect(at).unwrap();
    refused("set_nonblocking", stream.set_nonblocking(true));
    refused("set_read_timeout", stream.set_read_timeout(Some(Duration::from_secs(1))));
    refused("set_write_timeout", stream.set_write_timeout(Some(Duration::from_secs(1))));
    refused("peek", stream.peek(&mut [0u8; 1]));
    refused("shutdown(Read)", stream.shutdown(Shutdown::Read));
    assert!(stream.set_read_timeout(None).is_ok(), "unsetting a timeout is nothing to do");
    assert_eq!(stream.read_timeout().unwrap(), None);
}

/// Not built in the kernel, pinned (plan 09-12, plan 09-13's record): no
/// name is resolved — the kernel has no resolver — and `(hostname, port)`
/// is refused `Unsupported`.
#[test]
fn not_built_no_name_is_resolved_and_a_hostname_is_refused_unsupported() {
    let err = ("localhost", 80u16).to_socket_addrs().expect_err("a hostname was resolved");
    println!("a hostname: {err} (kind {:?})", err.kind());
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported, "{err}");
}
