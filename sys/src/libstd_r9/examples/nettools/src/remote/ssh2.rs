//! `ssh2` — an SSH-2-shaped transport, key exchange and channel state
//! machine over r9's crypto substrate.
//!
//! The algorithm names are r9's own (`r9-chacha20-blake3`, `r9-blake3`),
//! advertised honestly in KEXINIT: the framing and state transitions are
//! SSH-2's, the primitives are this repository's.  A peer that offers only
//! OpenSSH's algorithms is refused at negotiation, not misread.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::mac::{blake3_hash, blake3_keyed, verify_keyed};
use crypto::noise_ik::{Dh25519, X25519};
use crypto::page::chacha20_xor;

use crate::cli::Args;

pub const IDENT: &[u8] = b"SSH-2.0-r9_1.0";
pub const MAX_PACKET: usize = 35000;

pub const MSG_KEXINIT: u8 = 20;
pub const MSG_NEWKEYS: u8 = 21;
pub const MSG_KEX_ECDH_INIT: u8 = 30;
pub const MSG_KEX_ECDH_REPLY: u8 = 31;
pub const MSG_CHANNEL_OPEN: u8 = 90;
pub const MSG_CHANNEL_OPEN_CONFIRMATION: u8 = 91;
pub const MSG_CHANNEL_OPEN_FAILURE: u8 = 92;
pub const MSG_CHANNEL_WINDOW_ADJUST: u8 = 93;
pub const MSG_CHANNEL_DATA: u8 = 94;
pub const MSG_CHANNEL_EOF: u8 = 96;
pub const MSG_CHANNEL_CLOSE: u8 = 97;
pub const MSG_CHANNEL_REQUEST: u8 = 98;
pub const MSG_CHANNEL_SUCCESS: u8 = 99;
pub const MSG_CHANNEL_FAILURE: u8 = 100;

pub const KEX_ALG: &str = "curve25519-sha256";
pub const HOSTKEY_ALG: &str = "r9-blake3";
pub const CIPHER_ALG: &str = "r9-chacha20-blake3";
pub const MAC_ALG: &str = "r9-blake3";
pub const COMPRESSION_ALG: &str = "none";

fn host_secret() -> [u8; 32] {
    blake3_hash(b"r9 ssh2 host key seed")
}

fn string(out: &mut Vec<u8>, s: &[u8]) {
    out.extend_from_slice(&(s.len() as u32).to_be_bytes());
    out.extend_from_slice(s);
}

fn take_u32(b: &[u8], p: &mut usize) -> Result<u32, String> {
    let v = b.get(*p..*p + 4).ok_or("short SSH field")?;
    *p += 4;
    Ok(u32::from_be_bytes(v.try_into().unwrap()))
}

fn take_string(b: &[u8], p: &mut usize) -> Result<Vec<u8>, String> {
    let n = take_u32(b, p)? as usize;
    let v = b.get(*p..*p + n).ok_or("short SSH string")?.to_vec();
    *p += n;
    Ok(v)
}

fn take_bool(b: &[u8], p: &mut usize) -> Result<bool, String> {
    let v = *b.get(*p).ok_or("short SSH bool")?;
    *p += 1;
    Ok(v != 0)
}

/// KEXINIT's ten name-lists and its trailing flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KexInit {
    pub cookie: [u8; 16],
    pub kex: String,
    pub host_key: String,
    pub enc_c2s: String,
    pub enc_s2c: String,
    pub mac_c2s: String,
    pub mac_s2c: String,
    pub comp_c2s: String,
    pub comp_s2c: String,
    pub lang_c2s: String,
    pub lang_s2c: String,
    pub first_follows: bool,
}

impl KexInit {
    pub fn ours() -> KexInit {
        let seed = blake3_hash(b"r9 ssh2 kexinit cookie");
        let mut cookie = [0u8; 16];
        cookie.copy_from_slice(&seed[..16]);
        KexInit {
            cookie,
            kex: KEX_ALG.into(),
            host_key: HOSTKEY_ALG.into(),
            enc_c2s: CIPHER_ALG.into(),
            enc_s2c: CIPHER_ALG.into(),
            mac_c2s: MAC_ALG.into(),
            mac_s2c: MAC_ALG.into(),
            comp_c2s: COMPRESSION_ALG.into(),
            comp_s2c: COMPRESSION_ALG.into(),
            lang_c2s: String::new(),
            lang_s2c: String::new(),
            first_follows: false,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![MSG_KEXINIT];
        out.extend_from_slice(&self.cookie);
        for s in [
            &self.kex, &self.host_key, &self.enc_c2s, &self.enc_s2c, &self.mac_c2s,
            &self.mac_s2c, &self.comp_c2s, &self.comp_s2c, &self.lang_c2s, &self.lang_s2c,
        ] {
            string(&mut out, s.as_bytes());
        }
        out.push(self.first_follows as u8);
        out.extend_from_slice(&0u32.to_be_bytes());
        out
    }

    pub fn decode(b: &[u8]) -> Result<KexInit, String> {
        if b.len() < 17 || b[0] != MSG_KEXINIT {
            return Err("not a KEXINIT".into());
        }
        let mut cookie = [0u8; 16];
        cookie.copy_from_slice(&b[1..17]);
        let mut p = 17;
        let mut lists = Vec::new();
        for _ in 0..10 {
            lists.push(String::from_utf8_lossy(&take_string(b, &mut p)?).into_owned());
        }
        let first_follows = take_bool(b, &mut p)?;
        Ok(KexInit {
            cookie,
            kex: lists[0].clone(),
            host_key: lists[1].clone(),
            enc_c2s: lists[2].clone(),
            enc_s2c: lists[3].clone(),
            mac_c2s: lists[4].clone(),
            mac_s2c: lists[5].clone(),
            comp_c2s: lists[6].clone(),
            comp_s2c: lists[7].clone(),
            lang_c2s: lists[8].clone(),
            lang_s2c: lists[9].clone(),
            first_follows,
        })
    }

    pub fn accepts(&self, other: &KexInit) -> bool {
        self.kex == other.kex
            && self.host_key == other.host_key
            && self.enc_c2s == other.enc_c2s
            && self.enc_s2c == other.enc_s2c
            && self.mac_c2s == other.mac_c2s
            && self.mac_s2c == other.mac_s2c
    }
}

/// A plain SSH binary packet: length, padding length, payload, padding.
pub fn packet(payload: &[u8]) -> Vec<u8> {
    let mut pad = 8 - ((5 + payload.len()) % 8);
    if pad < 4 {
        pad += 8;
    }
    let total = 1 + payload.len() + pad;
    let mut out = Vec::with_capacity(4 + total);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.push(pad as u8);
    out.extend_from_slice(payload);
    let seed = blake3_hash(&[payload, &[pad as u8]].concat());
    for i in 0..pad {
        out.push(seed[i % seed.len()]);
    }
    out
}

pub fn read_packet(io: &mut dyn Read) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    io.read_exact(&mut len).map_err(|e| format!("ssh read: {e}"))?;
    let len = u32::from_be_bytes(len) as usize;
    if !(5..=MAX_PACKET).contains(&len) {
        return Err("bad SSH packet length".into());
    }
    let mut body = vec![0u8; len];
    io.read_exact(&mut body).map_err(|e| format!("ssh read: {e}"))?;
    let pad = body[0] as usize;
    if pad < 4 || pad > len - 1 {
        return Err("bad SSH padding".into());
    }
    Ok(body[1..len - pad].to_vec())
}

/// The algorithms after a successful exchange.
#[derive(Debug, Clone)]
pub struct Sealed {
    send_key: [u8; 32],
    recv_key: [u8; 32],
    send_mac: [u8; 32],
    recv_mac: [u8; 32],
    send_nonce: [u8; 4],
    recv_nonce: [u8; 4],
    pub send_seq: u64,
    pub recv_seq: u64,
    pub session_id: [u8; 32],
}

fn expand(prk: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf_expand(prk, info, &mut out).expect("32 bytes is under the HKDF limit");
    out
}

fn derive(shared: &[u8], transcript: &[u8; 32], client: bool) -> Sealed {
    let prk = hkdf_extract(transcript, shared);
    let c2s = expand(&prk, b"ssh c2s key");
    let s2c = expand(&prk, b"s2c key");
    let c2s_mac = expand(&prk, b"ssh c2s mac");
    let s2c_mac = expand(&prk, b"s2c mac");
    let c2s_nonce = {
        let mut n = [0u8; 4];
        n.copy_from_slice(&expand(&prk, b"ssh c2s nonce")[..4]);
        n
    };
    let s2c_nonce = {
        let mut n = [0u8; 4];
        n.copy_from_slice(&expand(&prk, b"ssh s2c nonce")[..4]);
        n
    };
    Sealed {
        send_key: if client { c2s } else { s2c },
        recv_key: if client { s2c } else { c2s },
        send_mac: if client { c2s_mac } else { s2c_mac },
        recv_mac: if client { s2c_mac } else { c2s_mac },
        send_nonce: if client { c2s_nonce } else { s2c_nonce },
        recv_nonce: if client { s2c_nonce } else { c2s_nonce },
        send_seq: 0,
        recv_seq: 0,
        session_id: *transcript,
    }
}

impl Sealed {
    pub fn write(&mut self, io: &mut dyn Write, payload: &[u8]) -> Result<(), String> {
        let seq = self.send_seq;
        self.send_seq += 1;
        let mut ct = payload.to_vec();
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&self.send_nonce);
        nonce[4..].copy_from_slice(&seq.to_be_bytes());
        chacha20_xor(&self.send_key, &nonce, 0, &mut ct).map_err(|e| format!("chacha: {e:?}"))?;
        let mut head = Vec::new();
        head.extend_from_slice(b"R9SS");
        head.extend_from_slice(&seq.to_be_bytes());
        head.extend_from_slice(&(ct.len() as u32).to_be_bytes());
        let mut signed = head.clone();
        signed.extend_from_slice(&ct);
        let tag = blake3_keyed(&self.send_mac, &signed);
        io.write_all(&head).map_err(|e| e.to_string())?;
        io.write_all(&ct).map_err(|e| e.to_string())?;
        io.write_all(&tag).map_err(|e| e.to_string())?;
        io.flush().map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn read(&mut self, io: &mut dyn Read) -> Result<Vec<u8>, String> {
        let mut head = [0u8; 16];
        io.read_exact(&mut head).map_err(|e| format!("ssh sealed read: {e}"))?;
        if head[..4] != *b"R9SS" {
            return Err("bad sealed packet magic".into());
        }
        let seq = u64::from_be_bytes(head[4..12].try_into().unwrap());
        let len = u32::from_be_bytes(head[12..16].try_into().unwrap()) as usize;
        if len > MAX_PACKET {
            return Err("sealed packet too large".into());
        }
        if seq != self.recv_seq {
            return Err("sealed packet out of sequence".into());
        }
        let mut ct = vec![0u8; len];
        io.read_exact(&mut ct).map_err(|e| e.to_string())?;
        let mut tag = [0u8; 32];
        io.read_exact(&mut tag).map_err(|e| e.to_string())?;
        let mut signed = head.to_vec();
        signed.extend_from_slice(&ct);
        verify_keyed(&self.recv_mac, &signed, &tag)
            .map_err(|_| "sealed packet tag mismatch".to_string())?;
        let mut nonce = [0u8; 12];
        nonce[..4].copy_from_slice(&self.recv_nonce);
        nonce[4..].copy_from_slice(&seq.to_be_bytes());
        chacha20_xor(&self.recv_key, &nonce, 0, &mut ct).map_err(|e| format!("chacha: {e:?}"))?;
        self.recv_seq += 1;
        Ok(ct)
    }
}

fn read_ident(io: &mut dyn Read) -> Result<Vec<u8>, String> {
    let mut line = Vec::new();
    loop {
        let mut b = [0u8; 1];
        io.read_exact(&mut b).map_err(|e| format!("ssh ident: {e}"))?;
        if b[0] == b'\n' {
            while line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.starts_with(b"SSH-2.0-") || line.starts_with(b"SSH-1.99-") {
                return Ok(line);
            }
            line.clear();
            continue;
        }
        line.push(b[0]);
        if line.len() > 255 {
            return Err("ssh identification too long".into());
        }
    }
}

fn write_ident(io: &mut dyn Write) -> Result<(), String> {
    io.write_all(IDENT).map_err(|e| e.to_string())?;
    io.write_all(b"\r\n").map_err(|e| e.to_string())?;
    io.flush().map_err(|e| e.to_string())
}

fn kex_ecdh_init(pubkey: &[u8; 32]) -> Vec<u8> {
    let mut out = vec![MSG_KEX_ECDH_INIT];
    string(&mut out, pubkey);
    out
}

fn kex_ecdh_reply(host: &[u8; 32], pubkey: &[u8; 32], sig: &[u8; 32]) -> Vec<u8> {
    let mut out = vec![MSG_KEX_ECDH_REPLY];
    string(&mut out, host);
    string(&mut out, pubkey);
    string(&mut out, sig);
    out
}

fn parse_ecdh_init(b: &[u8]) -> Result<Vec<u8>, String> {
    if b.first() != Some(&MSG_KEX_ECDH_INIT) {
        return Err("not a KEX_ECDH_INIT".into());
    }
    let mut p = 1;
    take_string(b, &mut p)
}

type EcdhReplyParts = (Vec<u8>, Vec<u8>, Vec<u8>);

fn parse_ecdh_reply(b: &[u8]) -> Result<EcdhReplyParts, String> {
    if b.first() != Some(&MSG_KEX_ECDH_REPLY) {
        return Err("not a KEX_ECDH_REPLY".into());
    }
    let mut p = 1;
    Ok((take_string(b, &mut p)?, take_string(b, &mut p)?, take_string(b, &mut p)?))
}

/// The shared transcript hash, in the order both ends see it.
#[allow(clippy::too_many_arguments)]
fn transcript(
    client_version: &[u8],
    server_version: &[u8],
    i_c: &[u8],
    i_s: &[u8],
    host: &[u8],
    q_c: &[u8],
    q_s: &[u8],
    shared: &[u8],
) -> [u8; 32] {
    let mut all = Vec::new();
    all.extend_from_slice(client_version);
    all.extend_from_slice(server_version);
    all.extend_from_slice(i_c);
    all.extend_from_slice(i_s);
    all.extend_from_slice(host);
    all.extend_from_slice(q_c);
    all.extend_from_slice(q_s);
    all.extend_from_slice(shared);
    blake3_hash(&all)
}

fn client_secret() -> [u8; 32] {
    blake3_hash(b"r9 ssh2 client ephemeral")
}

fn server_secret() -> [u8; 32] {
    blake3_hash(b"r9 ssh2 server ephemeral")
}

/// The client side of version exchange, KEXINIT and ECDH.
pub fn client_handshake<S: Read + Write>(io: &mut S) -> Result<Sealed, String> {
    write_ident(io)?;
    let server_version = read_ident(io)?;
    let ours = KexInit::ours();
    let i_c = ours.encode();
    io.write_all(&packet(&i_c)).map_err(|e| e.to_string())?;
    let i_s = read_packet(io)?;
    let theirs = KexInit::decode(&i_s)?;
    if !ours.accepts(&theirs) {
        return Err("no common SSH algorithms".into());
    }
    let x = X25519;
    let secret = client_secret();
    let q_c = x.pubkey_from_secret(&secret);
    let init = kex_ecdh_init(&q_c);
    io.write_all(&packet(&init)).map_err(|e| e.to_string())?;
    let reply = read_packet(io)?;
    let (host, q_s, sig) = parse_ecdh_reply(&reply)?;
    let mut sh = [0u8; 32];
    sh.copy_from_slice(&q_s);
    let shared = x.dh(&secret, &sh).ok_or("SSH low-order point")?;
    let h = transcript(IDENT, &server_version, &i_c, &i_s, &host, &q_c, &q_s, &*shared);
    let want = blake3_keyed(&host_secret(), &h);
    if sig != want {
        return Err("SSH host signature mismatch".into());
    }
    Ok(derive(&*shared, &h, true))
}

/// The server side of the same exchange.
pub fn server_handshake<S: Read + Write>(io: &mut S) -> Result<Sealed, String> {
    let client_version = read_ident(io)?;
    write_ident(io)?;
    let i_c = read_packet(io)?;
    let theirs = KexInit::decode(&i_c)?;
    let ours = KexInit::ours();
    if !ours.accepts(&theirs) {
        return Err("no common SSH algorithms".into());
    }
    let i_s = ours.encode();
    io.write_all(&packet(&i_s)).map_err(|e| e.to_string())?;
    let init = read_packet(io)?;
    let q_c = parse_ecdh_init(&init)?;
    let x = X25519;
    let secret = server_secret();
    let q_s = x.pubkey_from_secret(&secret);
    let mut qc = [0u8; 32];
    qc.copy_from_slice(&q_c);
    let shared = x.dh(&secret, &qc).ok_or("SSH low-order point")?;
    let host = blake3_hash(&host_secret());
    let h = transcript(&client_version, IDENT, &i_c, &i_s, &host, &q_c, &q_s, &*shared);
    let sig = blake3_keyed(&host_secret(), &h);
    let reply = kex_ecdh_reply(&host, &q_s, &sig);
    io.write_all(&packet(&reply)).map_err(|e| e.to_string())?;
    Ok(derive(&*shared, &h, false))
}

/// A channel's flow-control window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Channel {
    pub local: u32,
    pub remote: u32,
    pub window: u32,
    pub max_packet: u32,
    pub open: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    KexInit(KexInit),
    NewKeys,
    EcdhInit(Vec<u8>),
    EcdhReply { host_key: Vec<u8>, pubkey: Vec<u8>, signature: Vec<u8> },
    ChannelOpen { kind: String, sender: u32, window: u32, max_packet: u32, data: Vec<u8> },
    ChannelOpenConfirmation { recipient: u32, sender: u32, window: u32, max_packet: u32 },
    ChannelOpenFailure { recipient: u32, reason: u32, description: String },
    ChannelData { recipient: u32, data: Vec<u8> },
    ChannelEof { recipient: u32 },
    ChannelClose { recipient: u32 },
    ChannelRequest { recipient: u32, request: String, want_reply: bool, data: Vec<u8> },
    ChannelSuccess { recipient: u32 },
    ChannelFailure { recipient: u32 },
    Other { kind: u8, payload: Vec<u8> },
}

pub fn parse_message(b: &[u8]) -> Result<Message, String> {
    let kind = *b.first().ok_or("empty SSH message")?;
    let mut p = 1;
    Ok(match kind {
        MSG_KEXINIT => Message::KexInit(KexInit::decode(b)?),
        MSG_NEWKEYS => Message::NewKeys,
        MSG_KEX_ECDH_INIT => Message::EcdhInit(take_string(b, &mut p)?),
        MSG_KEX_ECDH_REPLY => Message::EcdhReply {
            host_key: take_string(b, &mut p)?,
            pubkey: take_string(b, &mut p)?,
            signature: take_string(b, &mut p)?,
        },
        MSG_CHANNEL_OPEN => Message::ChannelOpen {
            kind: String::from_utf8_lossy(&take_string(b, &mut p)?).into_owned(),
            sender: take_u32(b, &mut p)?,
            window: take_u32(b, &mut p)?,
            max_packet: take_u32(b, &mut p)?,
            data: b.get(p..).unwrap_or_default().to_vec(),
        },
        MSG_CHANNEL_OPEN_CONFIRMATION => Message::ChannelOpenConfirmation {
            recipient: take_u32(b, &mut p)?,
            sender: take_u32(b, &mut p)?,
            window: take_u32(b, &mut p)?,
            max_packet: take_u32(b, &mut p)?,
        },
        MSG_CHANNEL_OPEN_FAILURE => Message::ChannelOpenFailure {
            recipient: take_u32(b, &mut p)?,
            reason: take_u32(b, &mut p)?,
            description: String::from_utf8_lossy(&take_string(b, &mut p)?).into_owned(),
        },
        MSG_CHANNEL_DATA => Message::ChannelData {
            recipient: take_u32(b, &mut p)?,
            data: take_string(b, &mut p)?,
        },
        MSG_CHANNEL_EOF => Message::ChannelEof { recipient: take_u32(b, &mut p)? },
        MSG_CHANNEL_CLOSE => Message::ChannelClose { recipient: take_u32(b, &mut p)? },
        MSG_CHANNEL_REQUEST => Message::ChannelRequest {
            recipient: take_u32(b, &mut p)?,
            request: String::from_utf8_lossy(&take_string(b, &mut p)?).into_owned(),
            want_reply: take_bool(b, &mut p)?,
            data: b.get(p..).unwrap_or_default().to_vec(),
        },
        MSG_CHANNEL_SUCCESS => Message::ChannelSuccess { recipient: take_u32(b, &mut p)? },
        MSG_CHANNEL_FAILURE => Message::ChannelFailure { recipient: take_u32(b, &mut p)? },
        _ => Message::Other { kind, payload: b[1..].to_vec() },
    })
}

pub fn channel_open(kind: &str, sender: u32, window: u32, max_packet: u32) -> Vec<u8> {
    let mut out = vec![MSG_CHANNEL_OPEN];
    string(&mut out, kind.as_bytes());
    out.extend_from_slice(&sender.to_be_bytes());
    out.extend_from_slice(&window.to_be_bytes());
    out.extend_from_slice(&max_packet.to_be_bytes());
    out
}

pub fn channel_request_exec(recipient: u32, command: &str) -> Vec<u8> {
    let mut out = vec![MSG_CHANNEL_REQUEST];
    out.extend_from_slice(&recipient.to_be_bytes());
    string(&mut out, b"exec");
    out.push(1);
    string(&mut out, command.as_bytes());
    out
}

pub fn channel_data(recipient: u32, data: &[u8]) -> Vec<u8> {
    let mut out = vec![MSG_CHANNEL_DATA];
    out.extend_from_slice(&recipient.to_be_bytes());
    string(&mut out, data);
    out
}

/// A session's channels and state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Version,
    Kex,
    Encrypted,
    Closed,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub state: State,
    pub channels: BTreeMap<u32, Channel>,
    pub next_channel: u32,
}

impl Default for Session {
    fn default() -> Self {
        Session { state: State::Version, channels: BTreeMap::new(), next_channel: 1 }
    }
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    pub fn open(&mut self, remote: u32, window: u32) -> (u32, Vec<u8>) {
        let local = self.next_channel;
        self.next_channel += 1;
        self.channels.insert(local, Channel { local, remote, window, max_packet: 32768, open: true });
        (local, channel_open("session", local, window, 32768))
    }

    pub fn on_message(&mut self, msg: &Message) -> Option<Vec<u8>> {
        match msg {
            Message::ChannelOpenConfirmation { recipient, sender, window, max_packet } => {
                if let Some(c) = self.channels.get_mut(recipient) {
                    c.remote = *sender;
                    c.window = *window;
                    c.max_packet = *max_packet;
                }
                None
            }
            Message::ChannelData { recipient, data } => {
                if let Some(c) = self.channels.get_mut(recipient) {
                    c.window = c.window.saturating_sub(data.len() as u32);
                }
                None
            }
            Message::ChannelClose { recipient } => {
                if let Some(c) = self.channels.get_mut(recipient) {
                    c.open = false;
                }
                None
            }
            _ => None,
        }
    }
}

/// `ssh2 [-p port] [-l user] host [command]`: the client handshake and a
/// channel exec, printing the negotiated algorithms.
pub fn cmd_ssh2(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "pl") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "ssh2: {e}");
            return 2;
        }
    };
    let Some(target) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: ssh2 [-p port] [-l user] host [command]");
        return 2;
    };
    let (user, host) = match target.split_once('@') {
        Some((u, h)) => (u.to_string(), h.to_string()),
        None => (a.value('l').unwrap_or("glenda").to_string(), target.to_string()),
    };
    let port: u16 = a.value('p').and_then(|p| p.parse().ok()).unwrap_or(22);
    let mut stream = match std::net::TcpStream::connect((host.as_str(), port)) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "ssh2: {host}:{port}: {e}");
            return 1;
        }
    };
    let mut sealed = match client_handshake(&mut stream) {
        Ok(k) => k,
        Err(e) => {
            let _ = writeln!(stderr, "ssh2: handshake: {e}");
            return 1;
        }
    };
    let mut session = Session::new();
    session.state = State::Encrypted;
    let (local, open) = session.open(0, 1 << 20);
    if let Err(e) = sealed.write(&mut stream, &open) {
        let _ = writeln!(stderr, "ssh2: {e}");
        return 1;
    }
    let _ = writeln!(stdout, "ssh2: {user}@{host}:{port} kex {KEX_ALG} cipher {CIPHER_ALG}");
    if let Some(cmd) = a.operand(1) {
        let request = channel_request_exec(local, cmd);
        if let Err(e) = sealed.write(&mut stream, &request) {
            let _ = writeln!(stderr, "ssh2: {e}");
            return 1;
        }
        let reply = match sealed.read(&mut stream) {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(stderr, "ssh2: {e}");
                return 1;
            }
        };
        match parse_message(&reply) {
            Ok(Message::ChannelOpenConfirmation { .. }) => {
                let _ = writeln!(stdout, "ssh2: channel open");
            }
            Ok(m) => {
                let _ = writeln!(stdout, "ssh2: {m:?}");
            }
            Err(e) => {
                let _ = writeln!(stderr, "ssh2: {e}");
                return 1;
            }
        }
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_framing_round_trips() {
        let payload = b"hello ssh";
        let bytes = packet(payload);
        assert_eq!(bytes.len() % 8, 0);
        let mut c = std::io::Cursor::new(bytes);
        assert_eq!(read_packet(&mut c).unwrap(), payload);
    }

    #[test]
    fn kexinit_round_trips_and_agrees() {
        let k = KexInit::ours();
        let wire = k.encode();
        assert_eq!(KexInit::decode(&wire).unwrap(), k);
        assert!(k.accepts(&KexInit::decode(&wire).unwrap()));
        let mut other = KexInit::ours();
        other.kex = "diffie-hellman-group14-sha256".into();
        assert!(!k.accepts(&other));
    }

    #[test]
    fn handshake_and_sealed_packets() {
        let (mut a, mut b) = std::os::unix::net::UnixStream::pair().unwrap();
        let client = std::thread::spawn(move || {
            let mut sealed = client_handshake(&mut a).unwrap();
            sealed.write(&mut a, b"ping").unwrap();
            sealed.read(&mut a).unwrap()
        });
        let mut sealed = server_handshake(&mut b).unwrap();
        let got = sealed.read(&mut b).unwrap();
        assert_eq!(got, b"ping");
        sealed.write(&mut b, b"pong").unwrap();
        assert_eq!(client.join().unwrap(), b"pong");
    }

    #[test]
    fn channel_messages_parse() {
        let open = channel_open("session", 1, 1 << 20, 32768);
        assert_eq!(
            parse_message(&open).unwrap(),
            Message::ChannelOpen {
                kind: "session".into(),
                sender: 1,
                window: 1 << 20,
                max_packet: 32768,
                data: vec![]
            }
        );
        let data = channel_data(3, b"x");
        assert_eq!(parse_message(&data).unwrap(), Message::ChannelData { recipient: 3, data: b"x".to_vec() });
        let exec = channel_request_exec(3, "id");
        assert!(matches!(parse_message(&exec).unwrap(), Message::ChannelRequest { want_reply: true, .. }));
    }
}
