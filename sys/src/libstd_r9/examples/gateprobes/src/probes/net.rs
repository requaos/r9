//! The networking probes: `tcpecho`, `svctcpecho`, `tcpblast` and
//! `netblast`.
#![forbid(unsafe_code)]

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use crate::args::short_flags;

// ---------------------------------------------------------------------------
// tcpecho
// ---------------------------------------------------------------------------

pub fn tcpecho(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: tcpecho".into());
    }
    let listener = TcpListener::bind("0.0.0.0:7").map_err(|e| {
        let _ = writeln!(out, "tcpecho: announce tcp!*!7: {e}");
        "announce".to_string()
    })?;
    writeln!(out, "tcpecho: announced").map_err(|e| e.to_string())?;
    for stream in listener.incoming() {
        let stream = stream.map_err(|e| {
            let _ = writeln!(out, "tcpecho: accept: {e}");
            "accept".to_string()
        })?;
        writeln!(out, "tcpecho: conn").map_err(|e| e.to_string())?;
        let mut read = stream.try_clone().map_err(|e| e.to_string())?;
        let mut write = stream;
        echo_conn(&mut read, &mut write).map_err(|e| {
            let _ = writeln!(out, "tcpecho: echo: {e}");
            "echo".to_string()
        })?;
    }
    Ok(())
}

/// One accepted conversation: everything it sends is written back, and its
/// end of file ends the conversation.
pub fn echo_conn<R: Read, W: Write>(reader: &mut R, writer: &mut W) -> std::io::Result<u64> {
    let mut buf = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(total);
        }
        writer.write_all(&buf[..n])?;
        total += n as u64;
    }
}

// ---------------------------------------------------------------------------
// svctcpecho
// ---------------------------------------------------------------------------

pub fn svctcpecho(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &[])?;
    let mut connect_only = false;
    for (flag, _) in flags {
        match flag {
            'c' => connect_only = true,
            _ => return Err("usage: svctcpecho [-c] net!addr!port".into()),
        }
    }
    if operands.len() != 1 {
        return Err("usage: svctcpecho [-c] net!addr!port".into());
    }
    let spec = &operands[0];
    let (host, port) = parse_net_addr(spec).ok_or_else(|| {
        let _ = writeln!(out, "svctcpecho: dial {spec}: bad address");
        "usage".to_string()
    })?;
    let mut stream = TcpStream::connect((host.as_str(), port)).map_err(|e| {
        let _ = writeln!(out, "svctcpecho: dial {spec}: {e}");
        "dial".to_string()
    })?;
    if connect_only {
        writeln!(out, "connected").map_err(|e| e.to_string())?;
        return Ok(());
    }
    let mut buf = [0u8; 255];
    let n = stream.read(&mut buf).map_err(|e| {
        let _ = writeln!(out, "svctcpecho: read: {e}");
        "read".to_string()
    })?;
    if n == 0 {
        return Err("read".into());
    }
    out.write_all(&buf[..n]).map_err(|e| e.to_string())
}

/// `net!addr!port`, or `addr!port`: the net word is the kernel's
/// (`tcp`), and `ticket` is the auth service's port.
pub fn parse_net_addr(spec: &str) -> Option<(String, u16)> {
    let parts: Vec<&str> = spec.split('!').collect();
    let (host, service) = match parts.as_slice() {
        [_, host, service] => (*host, *service),
        [host, service] => (*host, *service),
        _ => return None,
    };
    let port = match service {
        "ticket" => 567,
        other => other.parse().ok()?,
    };
    Some((host.to_string(), port))
}

// ---------------------------------------------------------------------------
// tcpblast
// ---------------------------------------------------------------------------

const BLKSZ: usize = 32 * 1024;
const DEFAULTN: usize = 64;

pub fn tcpblast(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if args.len() < 2 || args.len() > 3 {
        return Err("usage: tcpblast host port [rounds]".into());
    }
    let rounds = match args.get(2) {
        Some(text) => text.parse::<usize>().map_err(|_| {
            let _ = writeln!(out, "tcpblast: bad rounds {text}");
            "usage".to_string()
        })?,
        None => DEFAULTN,
    };
    if rounds == 0 {
        return Err("usage".into());
    }
    let addr = format!("{}:{}", args[0], args[1]);
    let stream = TcpStream::connect(addr.as_str()).map_err(|e| {
        let _ = writeln!(out, "tcpblast: dial tcp!{}!{}: {e}", args[0], args[1]);
        "dial".to_string()
    })?;
    blast_rounds(stream, rounds, out)
}

/// `rounds` patterned 32 KiB blocks written and read back through an echo.
pub fn blast_rounds<S: Read + Write>(
    mut stream: S,
    rounds: usize,
    out: &mut dyn Write,
) -> Result<(), String> {
    let mut want = vec![0u8; BLKSZ];
    let mut got = vec![0u8; BLKSZ];
    for round in 0..rounds {
        fill_block(&mut want, round);
        stream.write_all(&want).map_err(|e| {
            let _ = writeln!(out, "tcpblast: write failed round {round} at 0: {e}");
            "errors".to_string()
        })?;
        stream.read_exact(&mut got).map_err(|e| {
            let _ = writeln!(out, "tcpblast: read failed round {round} at 0: {e}");
            "errors".to_string()
        })?;
        if got != want {
            writeln!(out, "tcpblast: round {round} payload mismatch").map_err(|e| e.to_string())?;
            return Err("errors".into());
        }
        writeln!(out, "tcpblast: round {round} ok").map_err(|e| e.to_string())?;
    }
    writeln!(out, "tcpblast: done {rounds} rounds").map_err(|e| e.to_string())
}

pub fn fill_block(block: &mut [u8], round: usize) {
    for (i, byte) in block.iter_mut().enumerate() {
        *byte = ((round ^ i) & 0xff) as u8;
    }
}

// ---------------------------------------------------------------------------
// netblast
// ---------------------------------------------------------------------------

const FRAMESZ: usize = 60;
const DEFAULT_FRAMES: usize = 256;

/// The donor's 60-byte ARP request: broadcast, tpa 10.0.2.99, no responder.
pub const ARP_FRAME: [u8; FRAMESZ] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x52, 0x54, 0x00, 0x12, 0x34, 0x56, 0x08, 0x06, 0x00, 0x01,
    0x08, 0x00, 0x06, 0x04, 0x00, 0x01, 0x52, 0x54, 0x00, 0x12, 0x34, 0x56, 0x0a, 0x00, 0x02, 0x0f,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x0a, 0x00, 0x02, 0x63, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
];

pub fn netblast(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if args.is_empty() || args.len() > 2 {
        return Err("usage: netblast conv [count]".into());
    }
    let count = match args.get(1) {
        Some(text) => text.parse::<usize>().map_err(|_| {
            let _ = writeln!(out, "netblast: bad count {text}");
            "usage".to_string()
        })?,
        None => DEFAULT_FRAMES,
    };
    if count == 0 {
        return Err("usage".into());
    }
    let path = format!("/net/ether0/{}/data", args[0]);
    let file = OpenOptions::new().write(true).open(&path).map_err(|e| {
        let _ = writeln!(out, "netblast: open {path}: {e}");
        "open".to_string()
    })?;
    send_frames(file, count, out)
}

pub fn send_frames<W: Write>(mut sink: W, count: usize, out: &mut dyn Write) -> Result<(), String> {
    for i in 0..count {
        sink.write_all(&ARP_FRAME).map_err(|e| {
            let _ = writeln!(out, "netblast: write failed at {i}: {e}");
            "errors".to_string()
        })?;
    }
    writeln!(out, "netblast: sent {count} frames").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn a_loopback_echo_carries_every_byte_back() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let (mut read, mut write) = (stream.try_clone().unwrap(), stream);
            echo_conn(&mut read, &mut write).unwrap();
        });
        let mut client = TcpStream::connect(at).unwrap();
        let sent = b"r9 gate probe echo";
        client.write_all(sent).unwrap();
        let mut back = vec![0u8; sent.len()];
        client.read_exact(&mut back).unwrap();
        assert_eq!(back, sent);
        client.shutdown(std::net::Shutdown::Write).unwrap();
        drop(client);
        server.join().unwrap();
    }

    #[test]
    fn a_blast_round_is_the_rounds_pattern() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let (mut read, mut write) = (stream.try_clone().unwrap(), stream);
            echo_conn(&mut read, &mut write).unwrap();
        });
        let client = TcpStream::connect(at).unwrap();
        let mut out = Vec::new();
        blast_rounds(client, 2, &mut out).unwrap();
        drop(out);
        server.join().unwrap();

        let mut block = vec![0u8; 16];
        fill_block(&mut block, 3);
        assert_eq!(block[0], 3);
        assert_eq!(block[1], 2);
    }

    #[test]
    fn netblast_writes_the_donor_frame() {
        assert_eq!(ARP_FRAME.len(), FRAMESZ);
        assert_eq!(&ARP_FRAME[38..42], &[0x0a, 0x00, 0x02, 0x63]);
        let mut sink = Vec::new();
        let mut out = Vec::new();
        send_frames(&mut sink, 3, &mut out).unwrap();
        assert_eq!(sink.len(), 3 * FRAMESZ);
        assert_eq!(String::from_utf8(out).unwrap(), "netblast: sent 3 frames\n");
    }

    #[test]
    fn service_addresses_parse() {
        assert_eq!(parse_net_addr("tcp!127.0.0.1!567"), Some(("127.0.0.1".into(), 567)));
        assert_eq!(parse_net_addr("127.0.0.1!ticket"), Some(("127.0.0.1".into(), 567)));
        assert_eq!(parse_net_addr("tcp!10.0.0.1!7"), Some(("10.0.0.1".into(), 7)));
        assert_eq!(parse_net_addr("nonsense"), None);
    }
}
