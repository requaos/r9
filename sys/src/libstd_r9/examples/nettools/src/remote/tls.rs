//! `tlsclient`/`tlssrv` — a framed, encrypted tunnel built on r9's own
//! crypto substrate (ChaCha20 + keyed BLAKE3 + HKDF-SHA256).  The wire
//! carries a magic, the frame kind and sequence, the ciphertext and a tag;
//! a replayed sequence is refused.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::mac::{blake3_keyed, verify_keyed};
use crypto::page::chacha20_xor;

use crate::cli::Args;

pub const MAGIC: [u8; 4] = *b"R9TL";
pub const VERSION: u8 = 1;
pub const MAX_FRAME: usize = 1 << 20;
pub const TAG_LEN: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Data = 1,
    Close = 2,
    Ping = 3,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Kind> {
        Some(match v {
            1 => Kind::Data,
            2 => Kind::Close,
            3 => Kind::Ping,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub seq: u64,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Keys {
    send_key: [u8; 32],
    recv_key: [u8; 32],
    send_nonce: [u8; 4],
    recv_nonce: [u8; 4],
    send_mac: [u8; 32],
    recv_mac: [u8; 32],
}

fn expand(prk: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf_expand(prk, info, &mut out).expect("32 bytes is under the HKDF limit");
    out
}

/// Derive a direction's keys from the shared secret and the side.
pub fn derive(secret: &[u8], client: bool) -> Keys {
    let prk = hkdf_extract(b"r9-aead-v1", secret);
    let c2s_key = expand(&prk, b"client to server key");
    let s2c_key = expand(&prk, b"server to client key");
    let c2s_nonce = {
        let mut n = [0u8; 4];
        n.copy_from_slice(&expand(&prk, b"client nonce")[..4]);
        n
    };
    let s2c_nonce = {
        let mut n = [0u8; 4];
        n.copy_from_slice(&expand(&prk, b"server nonce")[..4]);
        n
    };
    let c2s_mac = expand(&prk, b"client mac");
    let s2c_mac = expand(&prk, b"server mac");
    if client {
        Keys {
            send_key: c2s_key,
            recv_key: s2c_key,
            send_nonce: c2s_nonce,
            recv_nonce: s2c_nonce,
            send_mac: c2s_mac,
            recv_mac: s2c_mac,
        }
    } else {
        Keys {
            send_key: s2c_key,
            recv_key: c2s_key,
            send_nonce: s2c_nonce,
            recv_nonce: c2s_nonce,
            send_mac: s2c_mac,
            recv_mac: c2s_mac,
        }
    }
}

pub fn nonce(prefix: [u8; 4], seq: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..4].copy_from_slice(&prefix);
    n[4..].copy_from_slice(&seq.to_be_bytes());
    n
}

/// A tunnel over one stream.
pub struct Tunnel<S: Read + Write> {
    io: S,
    keys: Keys,
    send_seq: u64,
    recv_seq: u64,
    closed: bool,
}

impl<S: Read + Write> Tunnel<S> {
    pub fn new(io: S, secret: &[u8], client: bool) -> Tunnel<S> {
        Tunnel { io, keys: derive(secret, client), send_seq: 0, recv_seq: 0, closed: false }
    }

    pub fn write(&mut self, kind: Kind, payload: &[u8]) -> Result<(), String> {
        if payload.len() > MAX_FRAME {
            return Err("tunnel frame too large".into());
        }
        let seq = self.send_seq;
        self.send_seq += 1;
        let mut ciphertext = payload.to_vec();
        chacha20_xor(&self.keys.send_key, &nonce(self.keys.send_nonce, seq), 0, &mut ciphertext)
            .map_err(|e| format!("chacha: {e:?}"))?;
        let mut header = Vec::with_capacity(17);
        header.extend_from_slice(&MAGIC);
        header.push(kind as u8);
        header.extend_from_slice(&seq.to_be_bytes());
        header.extend_from_slice(&(ciphertext.len() as u32).to_be_bytes());
        let mut signed = header.clone();
        signed.extend_from_slice(&ciphertext);
        let tag = blake3_keyed(&self.keys.send_mac, &signed);
        self.io.write_all(&header).map_err(|e| e.to_string())?;
        self.io.write_all(&ciphertext).map_err(|e| e.to_string())?;
        self.io.write_all(&tag).map_err(|e| e.to_string())?;
        self.io.flush().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn read(&mut self) -> Result<Option<Frame>, String> {
        let mut header = [0u8; 17];
        match self.io.read_exact(&mut header) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e.to_string()),
        }
        if header[..4] != MAGIC {
            return Err("bad tunnel magic".into());
        }
        let Some(kind) = Kind::from_u8(header[4]) else { return Err("bad tunnel kind".into()) };
        let seq = u64::from_be_bytes(header[5..13].try_into().unwrap());
        let len = u32::from_be_bytes(header[13..17].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err("tunnel frame too large".into());
        }
        if kind != Kind::Ping && seq < self.recv_seq {
            return Err("replayed tunnel frame".into());
        }
        let mut ciphertext = vec![0u8; len];
        self.io.read_exact(&mut ciphertext).map_err(|e| e.to_string())?;
        let mut tag = [0u8; TAG_LEN];
        self.io.read_exact(&mut tag).map_err(|e| e.to_string())?;
        let mut signed = header.to_vec();
        signed.extend_from_slice(&ciphertext);
        verify_keyed(&self.keys.recv_mac, &signed, &tag)
            .map_err(|_| "tunnel tag mismatch".to_string())?;
        let mut payload = ciphertext;
        chacha20_xor(&self.keys.recv_key, &nonce(self.keys.recv_nonce, seq), 0, &mut payload)
            .map_err(|e| format!("chacha: {e:?}"))?;
        self.recv_seq = self.recv_seq.max(seq + 1);
        if kind == Kind::Close {
            self.closed = true;
        }
        Ok(Some(Frame { kind, seq, payload }))
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }
}

fn handshake<S: Read + Write>(io: &mut S, client: bool) -> Result<(), String> {
    let hello = b"R9TLS1\n";
    io.write_all(hello).map_err(|e| e.to_string())?;
    io.flush().map_err(|e| e.to_string())?;
    let mut buf = [0u8; 7];
    io.read_exact(&mut buf).map_err(|e| format!("tunnel handshake: {e}"))?;
    if &buf != hello {
        return Err("tunnel handshake refused".into());
    }
    let _ = client;
    Ok(())
}

/// `tlsclient [-k key] [-t file] dialstring`: connect and pump standard
/// streams through the tunnel.
pub fn cmd_tlsclient(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "ktx") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 2;
        }
    };
    let Some(dial) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: tlsclient [-k key] host!port");
        return 2;
    };
    let secret = a.value('k').unwrap_or("r9-default-tunnel-key");
    let (host, port) = match crate::addr::parse_dial(dial) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 2;
        }
    };
    let mut stream = match TcpStream::connect((host.as_str(), port)) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "tlsclient: {e}");
            return 1;
        }
    };
    if let Err(e) = handshake(&mut stream, true) {
        let _ = writeln!(stderr, "tlsclient: {e}");
        return 1;
    }
    let mut tunnel = Tunnel::new(stream, secret.as_bytes(), true);
    let mut buf = [0u8; 8192];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if tunnel.write(Kind::Data, &buf[..n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
        match tunnel.read() {
            Ok(Some(frame)) if frame.kind == Kind::Data => {
                let _ = stdout.write_all(&frame.payload);
                let _ = stdout.flush();
            }
            Ok(Some(frame)) if frame.kind == Kind::Close => break,
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => break,
        }
    }
    let _ = tunnel.write(Kind::Close, &[]);
    0
}

/// `tlssrv [-k key] [-l addr] [-c cmd] [-1]`: accept tunneled connections.
pub fn cmd_tlssrv(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "klcr") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "tlssrv: {e}");
            return 2;
        }
    };
    let secret = a.value('k').unwrap_or("r9-default-tunnel-key");
    let addr = a.value('l').unwrap_or("0.0.0.0:443");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "tlssrv: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1');
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        if handshake(&mut stream, false).is_err() {
            continue;
        }
        let mut tunnel = Tunnel::new(stream, secret.as_bytes(), false);
        serve_tunnel(&mut tunnel);
        if one {
            return 0;
        }
    }
    0
}

fn serve_tunnel<S: Read + Write>(tunnel: &mut Tunnel<S>) {
    loop {
        match tunnel.read() {
            Ok(Some(frame)) if frame.kind == Kind::Data => {
                if tunnel.write(Kind::Data, &frame.payload).is_err() {
                    return;
                }
            }
            Ok(Some(frame)) if frame.kind == Kind::Close => return,
            Ok(Some(_)) => {}
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_encrypt_and_verify() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut client = Tunnel::new(a, b"secret", true);
        let mut server = Tunnel::new(b, b"secret", false);
        client.write(Kind::Data, b"hello tunnel").unwrap();
        let f = server.read().unwrap().unwrap();
        assert_eq!(f.payload, b"hello tunnel");
        server.write(Kind::Ping, b"").unwrap();
        assert_eq!(client.read().unwrap().unwrap().kind, Kind::Ping);
    }

    #[test]
    fn a_tampered_frame_is_refused() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut client = Tunnel::new(a, b"secret", true);
        client.write(Kind::Data, b"data").unwrap();
        drop(client);
        let mut bytes = Vec::new();
        (&b).read_to_end(&mut bytes).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        let mut server = Tunnel::new(std::io::Cursor::new(bytes), b"secret", false);
        assert!(server.read().is_err());
    }

    #[test]
    fn replay_is_refused() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut client = Tunnel::new(a, b"secret", true);
        client.write(Kind::Data, b"once").unwrap();
        drop(client);
        let mut bytes = Vec::new();
        (&b).read_to_end(&mut bytes).unwrap();
        let doubled = [bytes.clone(), bytes].concat();
        let mut server = Tunnel::new(std::io::Cursor::new(doubled), b"secret", false);
        assert_eq!(server.read().unwrap().unwrap().payload, b"once");
        assert!(server.read().is_err());
    }
}
