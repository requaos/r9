//! `nettest` exercises `std::net` over the kernel's `/net` conversations.
//!
//! Every check is a step in one sequence and names itself:
//! `nettest: ok <name>`.  The first failure ends the program —
//! `nettest: FAIL <name>: <what>`, exit 1 — and `nettest: PASS <n>
//! checks` is the last line.  A line that measures instead of checking
//! says `nettest: measured …`; the gate reads its shape and no number.
//!
//! The venue is the guest's own: the gate binds the kernel's network
//! device at /net and gives the loopback medium 127.0.0.1 and ::1 before
//! the program runs.  Every server side is a thread — there is no
//! non-blocking mode and no poll on r9, so a blocked read is a thread.
//!
//! What is checked:
//!
//!   * TCP over IPv4 and over IPv6: a listener and a client in this one
//!     process, 64 KiB each way in lockstep rounds, each side's
//!     addresses the other's mirror; `shutdown(Write)` is the peer's
//!     end of file;
//!   * a write past the kernel's 2 KiB send buffer, drained by a reader
//!     that only reads: the write that blocks;
//!   * one listener takes two connections in turn;
//!   * a clone of a stream writes to the same conversation, and its
//!     going does not end it;
//!   * a connect to a port nobody announced is refused, in the kind;
//!   * the options the kernel has: a time to live set and read, Nagle's
//!     algorithm off as its TCP is built, no error taken; and what has no
//!     verb is refused, not ignored;
//!   * UDP over IPv4 and over IPv6: a datagram and its sender's address,
//!     each way;
//!   * a connected socket sends, receives, answers `peer_addr`, and is
//!     not delivered another socket's datagram;
//!   * a short read truncates the datagram, and the next one is whole;
//!   * eight datagrams in flight all arrive in order, and a burst of 32
//!     is measured;
//!   * a name is refused as `NotFound` — the gate runs no /net/cs — and a
//!     literal address is not.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{
    Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV6, TcpListener, TcpStream, ToSocketAddrs,
    UdpSocket,
};
use std::sync::Barrier;
use std::thread;
use std::time::Duration;

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// What the echo leg carries each way: far past the kernel's 2 KiB buffers.
const THROUGH: usize = 64 * 1024;

/// One lockstep round: under the kernel's send buffer, so a round never
/// waits on a drain (two sides echoing more than that at once would wait
/// on each other for ever).
const ROUND: usize = 1024;

/// What the server of a check answers with.
type S<T> = Result<T, String>;

fn e(what: &str, err: io::Error) -> String {
    format!("{what}: {err}")
}

/// A server thread's answer: its panic, and its own error, are the
/// check's.
fn joined<T>(server: thread::JoinHandle<S<T>>) -> Result<T, String> {
    match server.join() {
        Ok(answer) => answer,
        Err(_) => Err("a server thread panicked".into()),
    }
}

fn main() {
    println!("nettest: std::net over /net conversations");
    let checks: &[(&str, fn() -> R)] = &[
        ("tcp-echo-v4", || tcp_echo("127.0.0.1:0")),
        ("tcp-echo-v6", || tcp_echo("[::1]:0")),
        ("tcp-blocked-write", tcp_blocked_write),
        ("tcp-two-in-turn", tcp_two_in_turn),
        ("tcp-try-clone", tcp_try_clone),
        ("tcp-refused", tcp_refused),
        ("tcp-options", tcp_options),
        ("tcp-refuses-what-has-no-verb", tcp_refuses_what_has_no_verb),
        ("udp-roundtrip-v4", || udp_roundtrip("127.0.0.1:0")),
        ("udp-roundtrip-v6", || udp_roundtrip("[::1]:0")),
        ("udp-connected", udp_connected),
        ("udp-datagram-at-once", udp_datagram_at_once),
        ("udp-burst", udp_burst),
        ("udp-refuses-what-has-no-verb", udp_refuses_what_has_no_verb),
        ("lookup-refuses-names", lookup_refuses_names),
    ];
    let mut passed = 0;
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("nettest: ok {name}"),
            Err(what) => {
                println!("nettest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
        passed += 1;
    }
    println!("nettest: PASS {passed} checks");
}

// ---------------------------------------------------------------------------
// TCP
// ---------------------------------------------------------------------------

/// A listener at `bind`, one connection through it, `THROUGH` bytes each
/// way in lockstep; then the client's `shutdown(Write)` is the server's
/// end of file — the server's thread ends on it, and would wait for ever
/// without it.
fn tcp_echo(bind: &str) -> R {
    let listener = TcpListener::bind(bind).map_err(|err| e("bind", err))?;
    let at = listener.local_addr().map_err(|err| e("the listener's address", err))?;
    if at.port() == 0 {
        return Err("the kernel left the ephemeral port at 0".into());
    }
    let server = thread::spawn(move || -> S<(usize, SocketAddr, SocketAddr)> {
        let (mut stream, peer) = listener.accept().map_err(|err| e("accept", err))?;
        let own = stream.local_addr().map_err(|err| e("the accepted stream's address", err))?;
        let mut buf = [0u8; ROUND];
        let mut echoed = 0usize;
        loop {
            let n = stream.read(&mut buf).map_err(|err| e("the server's read", err))?;
            if n == 0 {
                break;
            }
            stream.write_all(&buf[..n]).map_err(|err| e("the server's write", err))?;
            echoed += n;
        }
        Ok((echoed, own, peer))
    });
    let mut client = TcpStream::connect(at).map_err(|err| e("connect", err))?;
    let own = client.local_addr().map_err(|err| e("the stream's address", err))?;
    let peer = client.peer_addr().map_err(|err| e("the stream's peer", err))?;
    if peer != at {
        return Err(format!("the stream's peer is {peer}, the listener's address {at}"));
    }
    let sent: Vec<u8> = (0..THROUGH).map(|i| (i * 7 + 13) as u8).collect();
    let mut back = [0u8; ROUND];
    for (round, chunk) in sent.chunks(ROUND).enumerate() {
        client.write_all(chunk).map_err(|err| e("the client's write", err))?;
        client.read_exact(&mut back[..chunk.len()]).map_err(|err| e("the client's read", err))?;
        if back[..chunk.len()] != chunk[..] {
            return Err(format!("round {round}: the echo is not what was sent"));
        }
    }
    client.shutdown(Shutdown::Write).map_err(|err| e("shutdown(Write)", err))?;
    drop(client);
    let (echoed, server_local, server_peer) = joined(server)?;
    if echoed != THROUGH {
        return Err(format!("the server echoed {echoed} bytes of {THROUGH}"));
    }
    if server_peer != own {
        return Err(format!(
            "the accepted stream's peer is {server_peer}, the client's own address {own}"
        ));
    }
    if server_local != at {
        return Err(format!(
            "the accepted stream's address is {server_local}, the listener's {at}"
        ));
    }
    Ok(())
}

/// `THROUGH` bytes in one `write_all` to a server that only reads: more
/// than the kernel's send buffer holds, so the write blocks until the
/// far side drains it.
fn tcp_blocked_write() -> R {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let at = listener.local_addr().map_err(|err| e("the listener's address", err))?;
    let server = thread::spawn(move || -> S<usize> {
        let (mut stream, _) = listener.accept().map_err(|err| e("accept", err))?;
        let mut buf = [0u8; 4096];
        let mut seen = 0usize;
        loop {
            let n = stream.read(&mut buf).map_err(|err| e("the sink's read", err))?;
            if n == 0 {
                break;
            }
            seen += n;
        }
        Ok(seen)
    });
    let mut client = TcpStream::connect(at).map_err(|err| e("connect", err))?;
    client.write_all(&vec![0x5a; THROUGH]).map_err(|err| e("the blocked write", err))?;
    client.shutdown(Shutdown::Write).map_err(|err| e("shutdown(Write)", err))?;
    drop(client);
    let seen = joined(server)?;
    if seen != THROUGH {
        return Err(format!("the sink read {seen} bytes of {THROUGH}"));
    }
    Ok(())
}

/// One listener, two connections in turn: the listener's conversation
/// outlives the first accepted one.
fn tcp_two_in_turn() -> R {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let at = listener.local_addr().map_err(|err| e("the listener's address", err))?;
    let server = thread::spawn(move || -> S<Vec<SocketAddr>> {
        let mut peers = Vec::new();
        for _ in 0..2 {
            let (mut stream, peer) = listener.accept().map_err(|err| e("accept", err))?;
            let mut word = [0u8; 5];
            stream.read_exact(&mut word).map_err(|err| e("the server's read", err))?;
            if &word != b"hello" {
                return Err(format!("the server read {word:?}, not hello"));
            }
            peers.push(peer);
        }
        Ok(peers)
    });
    for _ in 0..2 {
        let mut client = TcpStream::connect(at).map_err(|err| e("connect", err))?;
        client.write_all(b"hello").map_err(|err| e("the client's write", err))?;
        drop(client);
    }
    let peers = joined(server)?;
    if peers.iter().any(|peer| peer.ip() != at.ip() || peer.port() == 0) {
        return Err(format!(
            "the two connections came from {peers:?}, the listener's address {at}"
        ));
    }
    Ok(())
}

/// A clone writes to the same conversation, and the clone's going leaves
/// it open for the original.
fn tcp_try_clone() -> R {
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let at = listener.local_addr().map_err(|err| e("the listener's address", err))?;
    let server = thread::spawn(move || -> S<Vec<u8>> {
        let (mut stream, _) = listener.accept().map_err(|err| e("accept", err))?;
        let mut got = Vec::new();
        stream.read_to_end(&mut got).map_err(|err| e("the server's read", err))?;
        Ok(got)
    });
    let mut client = TcpStream::connect(at).map_err(|err| e("connect", err))?;
    let mut clone = client.try_clone().map_err(|err| e("try_clone", err))?;
    client.write_all(b"first ").map_err(|err| e("the stream's write", err))?;
    clone.write_all(b"second").map_err(|err| e("the clone's write", err))?;
    drop(clone);
    client
        .write_all(b" third")
        .map_err(|err| e("the stream's write after the clone's going", err))?;
    drop(client);
    let got = joined(server)?;
    if got != b"first second third" {
        return Err(format!("the server read {:?}", String::from_utf8_lossy(&got)));
    }
    Ok(())
}

/// A port nobody announces: the connect is refused, in the kind.
fn tcp_refused() -> R {
    let at = {
        let held = TcpListener::bind("127.0.0.1:0").map_err(|err| e("bind", err))?;
        held.local_addr().map_err(|err| e("the listener's address", err))?
    };
    match TcpStream::connect(at) {
        Ok(_) => Err(format!("a connect to {at}, which nobody announces, was answered")),
        Err(err) if err.kind() == ErrorKind::ConnectionRefused => Ok(()),
        Err(err) => Err(format!("the refusal came as {err:?}, not ConnectionRefused")),
    }
}

/// A listener whose thread holds one accepted stream until it ends: the
/// connection the option checks are made on.  The thread answers with
/// the peer it saw.
fn held() -> io::Result<(TcpStream, thread::JoinHandle<S<SocketAddr>>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let at = listener.local_addr()?;
    let server = thread::spawn(move || {
        let (mut stream, peer) = listener.accept().map_err(|err| e("accept", err))?;
        let mut buf = [0u8; 1024];
        while stream.read(&mut buf).map_err(|err| e("the held stream's read", err))? != 0 {}
        Ok(peer)
    });
    let client = TcpStream::connect(at)?;
    Ok((client, server))
}

/// The options the kernel has, on one held connection.
fn tcp_options() -> R {
    let (stream, server) = held().map_err(|err| e("a connection", err))?;
    let first = stream.ttl().map_err(|err| e("ttl", err))?;
    println!("nettest: measured a stream's time to live as the kernel builds it: {first}");
    if first == 0 || first > 255 {
        return Err(format!("a time to live of {first} is none"));
    }
    if !stream.nodelay().map_err(|err| e("nodelay", err))? {
        return Err("Nagle's algorithm is on; the kernel builds its TCP without it".into());
    }
    // Nothing to do: the stream already sends at once.
    stream.set_nodelay(true).map_err(|err| e("set_nodelay(true)", err))?;
    stream.set_ttl(64).map_err(|err| e("set_ttl(64)", err))?;
    let ttl = stream.ttl().map_err(|err| e("ttl after set_ttl", err))?;
    if ttl != 64 {
        return Err(format!("the time to live reads {ttl} after it was set to 64"));
    }
    if stream.take_error().map_err(|err| e("take_error", err))?.is_some() {
        return Err("an error was waiting on a stream that had none".into());
    }
    drop(stream);
    let peer = joined(server)?;
    if peer.ip() != Ipv4Addr::LOCALHOST {
        return Err(format!("the held stream's peer is {peer}"));
    }
    Ok(())
}

/// What has no verb on the kernel: refused with `Unsupported`, never
/// accepted and never ignored.
fn refused<T>(what: &str, answer: io::Result<T>) -> R {
    match answer {
        Ok(_) => Err(format!("{what} was accepted: the kernel has no such verb")),
        Err(err) if err.kind() == ErrorKind::Unsupported => Ok(()),
        Err(err) => Err(format!("{what} came back as {err:?}, not Unsupported")),
    }
}

fn tcp_refuses_what_has_no_verb() -> R {
    let (stream, server) = held().map_err(|err| e("a connection", err))?;
    let mut buf = [0u8; 16];
    let timeout = Duration::from_secs(1);
    refused("set_nonblocking(true)", stream.set_nonblocking(true))?;
    refused("set_nodelay(false)", stream.set_nodelay(false))?;
    refused("peek", stream.peek(&mut buf))?;
    refused("set_read_timeout", stream.set_read_timeout(Some(timeout)))?;
    refused("set_write_timeout", stream.set_write_timeout(Some(timeout)))?;
    refused("shutdown(Read)", stream.shutdown(Shutdown::Read))?;
    // Blocking, with no timeout, is the one mode: setting it is nothing to do.
    stream.set_nonblocking(false).map_err(|err| e("set_nonblocking(false)", err))?;
    stream.set_read_timeout(None).map_err(|err| e("set_read_timeout(None)", err))?;
    stream.set_write_timeout(None).map_err(|err| e("set_write_timeout(None)", err))?;
    if stream.read_timeout().map_err(|err| e("read_timeout", err))?.is_some() {
        return Err("a read timeout is set where none was kept".into());
    }
    drop(stream);
    joined(server)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// UDP
// ---------------------------------------------------------------------------

/// Two sockets bound on `bind`: the first and the second, and each one's
/// address.
fn udp_pair(bind: &str) -> io::Result<(UdpSocket, UdpSocket, SocketAddr, SocketAddr)> {
    let a = UdpSocket::bind(bind)?;
    let b = UdpSocket::bind(bind)?;
    let a_at = a.local_addr()?;
    let b_at = b.local_addr()?;
    if a_at.port() == 0 || a_at.port() == b_at.port() {
        return Err(io::Error::other(
            "the kernel left an ephemeral port at 0, or gave one port to two sockets",
        ));
    }
    Ok((a, b, a_at, b_at))
}

/// A datagram each way, with the sender's address each time.
fn udp_roundtrip(bind: &str) -> R {
    let (a, b, a_at, b_at) = udp_pair(bind).map_err(|err| e("bind", err))?;
    if a_at.ip() != b_at.ip() {
        return Err(format!("two sockets bound on {bind} came out at {a_at} and {b_at}"));
    }
    let mut buf = [0u8; 64];
    let sent = b"the payload";
    let n = a.send_to(sent, b_at).map_err(|err| e("send_to", err))?;
    if n != sent.len() {
        return Err(format!("send_to sent {n} bytes of {}", sent.len()));
    }
    let (n, from) = b.recv_from(&mut buf).map_err(|err| e("recv_from", err))?;
    if &buf[..n] != sent || from != a_at {
        return Err(format!(
            "recv_from got {n} bytes from {from}: the payload from {a_at} was sent"
        ));
    }
    let n = b.send_to(b"the reply", from).map_err(|err| e("send_to the reply", err))?;
    if n != b"the reply".len() {
        return Err(format!("the reply's send_to sent {n} bytes"));
    }
    let (n, from) = a.recv_from(&mut buf).map_err(|err| e("recv_from the reply", err))?;
    if &buf[..n] != b"the reply" || from != b_at {
        return Err(format!("the reply came as {n} bytes from {from}"));
    }
    Ok(())
}

/// A connected socket: it sends, receives and answers `peer_addr`; a
/// datagram from a third socket is not delivered to its `recv`; and it
/// still sends wherever it is told.
fn udp_connected() -> R {
    let (a, b, a_at, b_at) = udp_pair("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let c = UdpSocket::bind("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let c_at = c.local_addr().map_err(|err| e("the third socket's address", err))?;
    if a.peer_addr().is_ok() {
        return Err("a socket nobody connected answers peer_addr".into());
    }
    a.connect(b_at).map_err(|err| e("connect", err))?;
    if a.peer_addr().map_err(|err| e("peer_addr", err))? != b_at {
        return Err("peer_addr is not the address the socket was connected to".into());
    }
    let mut buf = [0u8; 64];
    if a.send(b"one").map_err(|err| e("send", err))? != 3 {
        return Err("send did not send the three bytes".into());
    }
    let (n, from) = b.recv_from(&mut buf).map_err(|err| e("recv_from", err))?;
    if &buf[..n] != b"one" || from != a_at {
        return Err(format!("the first datagram came as {n} bytes from {from}"));
    }
    b.send_to(b"two", a_at).map_err(|err| e("send_to", err))?;
    let n = a.recv(&mut buf).map_err(|err| e("recv", err))?;
    if &buf[..n] != b"two" {
        return Err(format!("recv got {n} bytes that are not the datagram sent"));
    }
    // From elsewhere: not for this socket.
    c.send_to(b"stray", a_at).map_err(|err| e("send_to", err))?;
    b.send_to(b"three", a_at).map_err(|err| e("send_to", err))?;
    let n = a.recv(&mut buf).map_err(|err| e("recv after a stray datagram", err))?;
    if &buf[..n] != b"three" {
        return Err(format!(
            "recv got {n} bytes after a stray datagram: {}",
            String::from_utf8_lossy(&buf[..n])
        ));
    }
    a.send_to(b"anywhere", c_at).map_err(|err| e("send_to a third socket", err))?;
    let (n, from) = c.recv_from(&mut buf).map_err(|err| e("recv_from", err))?;
    if &buf[..n] != b"anywhere" || from != a_at {
        return Err(format!("the third socket got {n} bytes from {from}"));
    }
    Ok(())
}

/// A read shorter than the datagram takes what fits and discards the
/// rest; the next datagram is whole.
fn udp_datagram_at_once() -> R {
    let (a, b, _, b_at) = udp_pair("127.0.0.1:0").map_err(|err| e("bind", err))?;
    a.send_to(&[7u8; 100], b_at).map_err(|err| e("send_to", err))?;
    a.send_to(&[9u8; 7], b_at).map_err(|err| e("send_to", err))?;
    let mut small = [0u8; 20];
    let (n, _) = b.recv_from(&mut small).map_err(|err| e("recv_from", err))?;
    if n != small.len() || small != [7u8; 20] {
        return Err(format!("a 100-byte datagram into 20 bytes read {n}"));
    }
    let mut buf = [0u8; 64];
    let (n, _) = b.recv_from(&mut buf).map_err(|err| e("recv_from", err))?;
    if n != 7 || buf[..n] != [9u8; 7] {
        return Err(format!("the datagram after a truncated one read {n} bytes"));
    }
    Ok(())
}

/// Eight datagrams sent before any is read all arrive, in order.  Then
/// thirty-two are sent the same way — the reader waits at a barrier until
/// every one is written — and what arrived is measured: the sender's last
/// datagram, after a pause, ends the count.
fn udp_burst() -> R {
    let (a, b, a_at, b_at) = udp_pair("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let mut buf = [0u8; 64];
    for i in 0..8u8 {
        a.send_to(&[i; 16], b_at).map_err(|err| e("send_to", err))?;
    }
    for i in 0..8u8 {
        let (n, from) = b.recv_from(&mut buf).map_err(|err| e("recv_from", err))?;
        if n != 16 || buf[0] != i || from != a_at {
            return Err(format!(
                "datagram {} of the eight came as {n} bytes, its first byte {}, from {from}",
                i + 1,
                buf[0]
            ));
        }
    }
    // On the heap: a thread is forked with RFMEM, which shares the heap
    // and the statics and copies the stack — a barrier on this stack
    // would be one barrier here and another in the thread, and each would
    // wait for the other for ever.
    let all_sent = Box::new(Barrier::new(2));
    let measured = thread::scope(|threads| -> R {
        let all_sent = &all_sent;
        threads.spawn(move || {
            for i in 0..32u8 {
                a.send_to(&[i; 16], b_at).expect("nettest: the burst's send_to");
            }
            all_sent.wait();
            thread::sleep(Duration::from_millis(500));
            a.send_to(&[0xff; 16], b_at).expect("nettest: the burst's last send_to");
        });
        // Nothing is read until every datagram is written.
        all_sent.wait();
        let mut arrived = 0usize;
        loop {
            let (n, _) = match b.recv_from(&mut buf) {
                Ok(received) => received,
                Err(err) => return Err(e("recv_from in the burst", err)),
            };
            if n == 16 && buf[0] == 0xff {
                break;
            }
            arrived += 1;
        }
        println!(
            "nettest: measured a burst of 32 datagrams sent before any was read: {arrived} arrived"
        );
        Ok(())
    });
    measured
}

fn udp_refuses_what_has_no_verb() -> R {
    let (a, _b, _, _) = udp_pair("127.0.0.1:0").map_err(|err| e("bind", err))?;
    let mut buf = [0u8; 16];
    let timeout = Duration::from_secs(1);
    refused("set_nonblocking(true)", a.set_nonblocking(true))?;
    refused("peek", a.peek(&mut buf))?;
    refused("peek_from", a.peek_from(&mut buf))?;
    refused("set_read_timeout", a.set_read_timeout(Some(timeout)))?;
    refused("set_broadcast(true)", a.set_broadcast(true))?;
    refused(
        "join_multicast_v4",
        a.join_multicast_v4(&Ipv4Addr::new(224, 0, 0, 1), &Ipv4Addr::LOCALHOST),
    )?;
    a.set_nonblocking(false).map_err(|err| e("set_nonblocking(false)", err))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------

/// The gate runs no /net/cs, so a name is untranslated and refused as
/// `NotFound` (lookup is supported, the name was not found); a literal
/// address never needs cs.
fn lookup_refuses_names() -> R {
    fn refused_name(what: &str, answer: io::Result<impl Sized>) -> R {
        match answer {
            Ok(_) => Err(format!("{what} was resolved with no /net/cs")),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            Err(err) => Err(format!("{what} came back as {err:?}, not NotFound")),
        }
    }
    for name in ["localhost", "nonexistent.invalid"] {
        refused_name(name, (name, 80u16).to_socket_addrs())?;
    }
    refused_name("localhost:80", "localhost:80".to_socket_addrs())?;
    let v4: Vec<SocketAddr> =
        "127.0.0.1:80".to_socket_addrs().map_err(|err| e("127.0.0.1:80", err))?.collect();
    if v4 != [SocketAddr::from((Ipv4Addr::LOCALHOST, 80))] {
        return Err(format!("127.0.0.1:80 resolved to {v4:?}"));
    }
    let v6: Vec<SocketAddr> =
        "[::1]:80".to_socket_addrs().map_err(|err| e("[::1]:80", err))?.collect();
    if v6 != [SocketAddr::V6(SocketAddrV6::new(Ipv6Addr::LOCALHOST, 80, 0, 0))] {
        return Err(format!("[::1]:80 resolved to {v6:?}"));
    }
    Ok(())
}
