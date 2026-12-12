//! `ssh2` — an SSH-2 transport, key exchange and channel state machine.
//!
//! KEXINIT advertises OpenSSH's `curve25519-sha256`, `ssh-ed25519` and
//! `chacha20-poly1305@openssh.com` first, with r9's own
//! `r9-curve25519-blake3` / `r9-blake3` / `r9-chacha20-blake3` second for
//! old peers.  Curve25519, Ed25519 and the OpenSSH AEAD construction come
//! from RustCrypto crates; the r9 variants stay on the repository's keyed
//! BLAKE3 substrate.

use std::collections::BTreeMap;
use std::io::{Read, Write};

use crypto::cert::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::mac::{blake3_hash, blake3_keyed, verify_keyed};
use crypto::noise_ik::{Dh25519, X25519};
use crypto::page::chacha20_xor;
use sha2::{Digest, Sha256};
use ssh_cipher::aead::{AeadInOut as _, KeyInit as _};
use ssh_cipher::cipher::{KeyIvInit as _, StreamCipher as _};
use ssh_cipher::{ChaCha20, ChaCha20Poly1305, ChaChaKey, ChaChaNonce, Tag};

use crate::cli::Args;

pub const IDENT: &[u8] = b"SSH-2.0-r9_1.0";
pub const MAX_PACKET: usize = 35000;

pub const MSG_EXT_INFO: u8 = 7;
pub const MSG_KEXINIT: u8 = 20;
pub const MSG_NEWKEYS: u8 = 21;
pub const MSG_USERAUTH_REQUEST: u8 = 50;
pub const MSG_USERAUTH_SUCCESS: u8 = 52;
pub const MSG_GLOBAL_REQUEST: u8 = 80;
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
pub const HOSTKEY_ALG: &str = "ssh-ed25519";
pub const CIPHER_ALG: &str = "chacha20-poly1305@openssh.com";
pub const MAC_ALG: &str = "hmac-sha2-256";
pub const KEX_ALG_R9: &str = "r9-curve25519-blake3";
pub const HOSTKEY_ALG_R9: &str = "r9-blake3";
pub const CIPHER_ALG_R9: &str = "r9-chacha20-blake3";
pub const MAC_ALG_R9: &str = "r9-blake3";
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

/// Which algorithm family the two KEXINITs agreed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Standard,
    R9,
}

/// The chosen algorithms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Negotiated {
    pub kex: String,
    pub host_key: String,
    pub cipher_c2s: String,
    pub cipher_s2c: String,
    pub mac_c2s: String,
    pub mac_s2c: String,
    pub mode: Mode,
}

fn pick(client: &str, server: &str) -> Option<String> {
    client
        .split(',')
        .map(str::trim)
        .find(|candidate| {
            !candidate.is_empty() && server.split(',').any(|other| other.trim() == *candidate)
        })
        .map(str::to_string)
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
            kex: format!("{KEX_ALG},{KEX_ALG_R9}"),
            host_key: format!("{HOSTKEY_ALG},{HOSTKEY_ALG_R9}"),
            enc_c2s: format!("{CIPHER_ALG},{CIPHER_ALG_R9}"),
            enc_s2c: format!("{CIPHER_ALG},{CIPHER_ALG_R9}"),
            mac_c2s: format!("{MAC_ALG},{MAC_ALG_R9}"),
            mac_s2c: format!("{MAC_ALG},{MAC_ALG_R9}"),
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

    /// Negotiate with `self` as the client and `other` as the server: the
    /// first client algorithm the server also offers wins (RFC 4253 §7.1).
    pub fn negotiate(&self, other: &KexInit) -> Option<Negotiated> {
        let kex = pick(&self.kex, &other.kex)?;
        let host_key = pick(&self.host_key, &other.host_key)?;
        let cipher_c2s = pick(&self.enc_c2s, &other.enc_c2s)?;
        let cipher_s2c = pick(&self.enc_s2c, &other.enc_s2c)?;
        let mac_c2s = pick(&self.mac_c2s, &other.mac_c2s)?;
        let mac_s2c = pick(&self.mac_s2c, &other.mac_s2c)?;
        let standard = kex == KEX_ALG
            && host_key == HOSTKEY_ALG
            && cipher_c2s == CIPHER_ALG
            && cipher_s2c == CIPHER_ALG;
        let r9 = kex == KEX_ALG_R9
            && host_key == HOSTKEY_ALG_R9
            && cipher_c2s == CIPHER_ALG_R9
            && cipher_s2c == CIPHER_ALG_R9;
        let mode = if standard {
            Mode::Standard
        } else if r9 {
            Mode::R9
        } else {
            return None;
        };
        Some(Negotiated { kex, host_key, cipher_c2s, cipher_s2c, mac_c2s, mac_s2c, mode })
    }

    pub fn accepts(&self, other: &KexInit) -> bool {
        self.negotiate(other).is_some()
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

#[derive(Debug, Clone)]
struct OpenSshKeys {
    send: [u8; 64],
    recv: [u8; 64],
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
    openssh: Option<OpenSshKeys>,
    pub send_seq: u64,
    pub recv_seq: u64,
    pub session_id: [u8; 32],
    pub negotiated: Negotiated,
}

fn expand(prk: &[u8; 32], info: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    hkdf_expand(prk, info, &mut out).expect("32 bytes is under the HKDF limit");
    out
}

fn derive(shared: &[u8], transcript: &[u8; 32], client: bool, negotiated: Negotiated) -> Sealed {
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
        openssh: None,
        send_seq: 0,
        recv_seq: 0,
        session_id: *transcript,
        negotiated,
    }
}

fn mpint_bytes(n: &[u8]) -> Vec<u8> {
    let mut bytes = n.to_vec();
    if bytes.first().is_some_and(|b| b & 0x80 != 0) {
        bytes.insert(0, 0);
    }
    let mut out = Vec::with_capacity(4 + bytes.len());
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&bytes);
    out
}

/// RFC 4253 §7.2: HASH(K || H || X || session_id), then HASH(K || H || K1...).
fn kdf_sha256(k: &[u8], h: &[u8; 32], letter: u8, session_id: &[u8; 32], len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    let mut all = Vec::new();
    while out.len() < len {
        let mut hasher = Sha256::new();
        hasher.update(k);
        hasher.update(h);
        if all.is_empty() {
            hasher.update([letter]);
            hasher.update(session_id);
        } else {
            hasher.update(&all);
        }
        let block = hasher.finalize();
        all.extend_from_slice(&block);
        out.extend_from_slice(&block);
    }
    out.truncate(len);
    out
}

fn derive_openssh(
    shared: &[u8],
    h: &[u8; 32],
    client: bool,
    negotiated: Negotiated,
) -> Sealed {
    let k = mpint_bytes(shared);
    let c2s = kdf_sha256(&k, h, b'A', h, 64);
    let s2c = kdf_sha256(&k, h, b'B', h, 64);
    let c2s_mac: [u8; 32] = kdf_sha256(&k, h, b'E', h, 32).try_into().expect("32-byte KDF output");
    let s2c_mac: [u8; 32] = kdf_sha256(&k, h, b'F', h, 32).try_into().expect("32-byte KDF output");
    let c2s: [u8; 64] = c2s.try_into().expect("64-byte KDF output");
    let s2c: [u8; 64] = s2c.try_into().expect("64-byte KDF output");
    Sealed {
        send_key: [0; 32],
        recv_key: [0; 32],
        send_mac: if client { c2s_mac } else { s2c_mac },
        recv_mac: if client { s2c_mac } else { c2s_mac },
        send_nonce: [0; 4],
        recv_nonce: [0; 4],
        openssh: Some(OpenSshKeys {
            send: if client { c2s } else { s2c },
            recv: if client { s2c } else { c2s },
        }),
        // KEXINIT, KEX_ECDH_INIT/REPLY and NEWKEYS each take one sequence.
        send_seq: 3,
        recv_seq: 3,
        session_id: *h,
        negotiated,
    }
}

fn split_key(key: &[u8; 64]) -> (&ChaChaKey, &ChaChaKey) {
    let (main, header) = key.split_at(32);
    (main.try_into().expect("32-byte main key"), header.try_into().expect("32-byte header key"))
}

fn openssh_seal(key: &[u8; 64], seq: u64, payload: &[u8]) -> Result<Vec<u8>, String> {
    if payload.len() > MAX_PACKET {
        return Err("sealed packet too large".into());
    }
    let mut pad = 8 - ((5 + payload.len()) % 8);
    if pad < 4 {
        pad += 8;
    }
    let packet_len = 1 + payload.len() + pad;
    if packet_len > MAX_PACKET {
        return Err("sealed packet too large".into());
    }
    let mut body = Vec::with_capacity(packet_len);
    body.push(pad as u8);
    body.extend_from_slice(payload);
    let seed = blake3_padding(payload, pad as u8);
    for i in 0..pad {
        body.push(seed[i % seed.len()]);
    }

    let (main, header) = split_key(key);
    let nonce = ChaChaNonce::from(seq.to_be_bytes());
    let mut encrypted_len = (packet_len as u32).to_be_bytes();
    ChaCha20::new(header, &nonce).apply_keystream(&mut encrypted_len);
    let tag = ChaCha20Poly1305::new(main)
        .encrypt_inout_detached(&nonce, &encrypted_len, body.as_mut_slice().into())
        .map_err(|_| "ssh cipher: encryption failed".to_string())?;

    let mut out = Vec::with_capacity(4 + packet_len + 16);
    out.extend_from_slice(&encrypted_len);
    out.extend_from_slice(&body);
    out.extend_from_slice(&tag);
    Ok(out)
}

fn openssh_open(key: &[u8; 64], seq: u64, io: &mut dyn Read) -> Result<Vec<u8>, String> {
    let mut encrypted_len = [0u8; 4];
    io.read_exact(&mut encrypted_len).map_err(|e| format!("ssh sealed read: {e}"))?;
    let (main, header) = split_key(key);
    let nonce = ChaChaNonce::from(seq.to_be_bytes());
    let mut length = encrypted_len;
    ChaCha20::new(header, &nonce).apply_keystream(&mut length);
    let packet_len = u32::from_be_bytes(length) as usize;
    if !(5..=MAX_PACKET).contains(&packet_len) {
        return Err("bad sealed packet length".into());
    }
    let mut body_and_tag = vec![0u8; packet_len + 16];
    io.read_exact(&mut body_and_tag).map_err(|e| format!("ssh sealed read: {e}"))?;
    let (body, tag) = body_and_tag.split_at_mut(packet_len);
    let tag = Tag::from(<[u8; 16]>::try_from(&*tag).expect("16-byte tag"));
    ChaCha20Poly1305::new(main)
        .decrypt_inout_detached(&nonce, &encrypted_len, body.into(), &tag)
        .map_err(|_| "sealed packet tag mismatch".to_string())?;
    let pad = body[0] as usize;
    if pad < 4 || pad > packet_len - 1 {
        return Err("bad SSH padding".into());
    }
    Ok(body[1..packet_len - pad].to_vec())
}

fn blake3_padding(payload: &[u8], pad: u8) -> [u8; 32] {
    blake3_hash(&[payload, &[pad]].concat())
}

impl Sealed {
    pub fn write(&mut self, io: &mut dyn Write, payload: &[u8]) -> Result<(), String> {
        let seq = self.send_seq;
        self.send_seq += 1;
        if let Some(keys) = &self.openssh {
            let packet = openssh_seal(&keys.send, seq, payload)?;
            io.write_all(&packet).map_err(|e| e.to_string())?;
            io.flush().map_err(|e| e.to_string())?;
            return Ok(());
        }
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
        let seq = self.recv_seq;
        if let Some(keys) = &self.openssh {
            let payload = openssh_open(&keys.recv, seq, io)?;
            self.recv_seq += 1;
            return Ok(payload);
        }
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

fn kex_ecdh_reply(host: &[u8], pubkey: &[u8; 32], sig: &[u8]) -> Vec<u8> {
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

fn ssh_string_into(hasher: &mut Sha256, s: &[u8]) {
    hasher.update((s.len() as u32).to_be_bytes());
    hasher.update(s);
}

/// RFC 5656's exchange hash for curve25519-sha256: SHA-256 over the
/// length-prefixed versions, KEXINITs, host key, ephemerals and mpint K.
#[allow(clippy::too_many_arguments)]
fn exchange_hash_sha256(
    client_version: &[u8],
    server_version: &[u8],
    i_c: &[u8],
    i_s: &[u8],
    host: &[u8],
    q_c: &[u8],
    q_s: &[u8],
    shared: &[u8],
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    ssh_string_into(&mut hasher, client_version);
    ssh_string_into(&mut hasher, server_version);
    ssh_string_into(&mut hasher, i_c);
    ssh_string_into(&mut hasher, i_s);
    ssh_string_into(&mut hasher, host);
    ssh_string_into(&mut hasher, q_c);
    ssh_string_into(&mut hasher, q_s);
    hasher.update(mpint_bytes(shared));
    hasher.finalize().into()
}

fn host_ed25519_seed() -> [u8; 32] {
    blake3_hash(b"r9 ssh2 ed25519 host key seed")
}

fn host_ed25519_public() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&host_ed25519_seed())
}

fn ssh_ed25519_host_key() -> Vec<u8> {
    let mut out = Vec::new();
    string(&mut out, b"ssh-ed25519");
    string(&mut out, &host_ed25519_public());
    out
}

fn ssh_ed25519_signature(transcript: &[u8; 32]) -> Vec<u8> {
    let signature = DalekEd25519.sign(&host_ed25519_seed(), b"", transcript);
    let mut out = Vec::new();
    string(&mut out, b"ssh-ed25519");
    string(&mut out, &signature);
    out
}

fn verify_ssh_ed25519(host: &[u8], transcript: &[u8; 32], signature: &[u8]) -> Result<(), String> {
    let mut p = 0;
    let host_alg = take_string(host, &mut p)?;
    let key = take_string(host, &mut p)?;
    if host_alg != b"ssh-ed25519" {
        return Err("SSH host key is not ssh-ed25519".into());
    }
    let key: [u8; 32] = key.try_into().map_err(|_| "bad ssh-ed25519 key".to_string())?;
    let mut p = 0;
    let sig_alg = take_string(signature, &mut p)?;
    let sig = take_string(signature, &mut p)?;
    if sig_alg != b"ssh-ed25519" {
        return Err("SSH signature is not ssh-ed25519".into());
    }
    let sig: [u8; 64] = sig.try_into().map_err(|_| "bad ssh-ed25519 signature".to_string())?;
    if DalekEd25519.verify_strict(&key, b"", transcript, &sig) {
        Ok(())
    } else {
        Err("SSH host signature mismatch".into())
    }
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
    let negotiated = ours.negotiate(&theirs).ok_or("no common SSH algorithms")?;
    match negotiated.mode {
        Mode::Standard => {
            client_handshake_standard(io, &server_version, &i_c, &i_s, negotiated)
        }
        Mode::R9 => client_handshake_r9(io, &server_version, &i_c, &i_s, negotiated),
    }
}

fn client_handshake_r9<S: Read + Write>(
    io: &mut S,
    server_version: &[u8],
    i_c: &[u8],
    i_s: &[u8],
    negotiated: Negotiated,
) -> Result<Sealed, String> {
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
    let h = transcript(IDENT, server_version, i_c, i_s, &host, &q_c, &q_s, &*shared);
    let want = blake3_keyed(&host_secret(), &h);
    if sig != want {
        return Err("SSH host signature mismatch".into());
    }
    Ok(derive(&*shared, &h, true, negotiated))
}

fn client_handshake_standard<S: Read + Write>(
    io: &mut S,
    server_version: &[u8],
    i_c: &[u8],
    i_s: &[u8],
    negotiated: Negotiated,
) -> Result<Sealed, String> {
    let x = X25519;
    let secret = client_secret();
    let q_c = x.pubkey_from_secret(&secret);
    io.write_all(&packet(&kex_ecdh_init(&q_c))).map_err(|e| e.to_string())?;
    let reply = read_packet(io)?;
    let (host, q_s, sig) = parse_ecdh_reply(&reply)?;
    let mut sh = [0u8; 32];
    sh.copy_from_slice(&q_s);
    let shared = x.dh(&secret, &sh).ok_or("SSH low-order point")?;
    let h = exchange_hash_sha256(IDENT, server_version, i_c, i_s, &host, &q_c, &q_s, &*shared);
    verify_ssh_ed25519(&host, &h, &sig)?;
    io.write_all(&packet(&[MSG_NEWKEYS])).map_err(|e| e.to_string())?;
    let newkeys = read_packet(io)?;
    if newkeys.first() != Some(&MSG_NEWKEYS) {
        return Err("expected SSH_MSG_NEWKEYS".into());
    }
    Ok(derive_openssh(&*shared, &h, true, negotiated))
}

/// The server side of the same exchange.
pub fn server_handshake<S: Read + Write>(io: &mut S) -> Result<Sealed, String> {
    let client_version = read_ident(io)?;
    write_ident(io)?;
    let i_c = read_packet(io)?;
    let theirs = KexInit::decode(&i_c)?;
    let ours = KexInit::ours();
    let negotiated = theirs.negotiate(&ours).ok_or("no common SSH algorithms")?;
    let i_s = ours.encode();
    io.write_all(&packet(&i_s)).map_err(|e| e.to_string())?;
    match negotiated.mode {
        Mode::Standard => {
            server_handshake_standard(io, &client_version, &i_c, &i_s, negotiated)
        }
        Mode::R9 => server_handshake_r9(io, &client_version, &i_c, &i_s, negotiated),
    }
}

fn server_handshake_r9<S: Read + Write>(
    io: &mut S,
    client_version: &[u8],
    i_c: &[u8],
    i_s: &[u8],
    negotiated: Negotiated,
) -> Result<Sealed, String> {
    let init = read_packet(io)?;
    let q_c = parse_ecdh_init(&init)?;
    let x = X25519;
    let secret = server_secret();
    let q_s = x.pubkey_from_secret(&secret);
    let mut qc = [0u8; 32];
    qc.copy_from_slice(&q_c);
    let shared = x.dh(&secret, &qc).ok_or("SSH low-order point")?;
    let host = blake3_hash(&host_secret());
    let h = transcript(client_version, IDENT, i_c, i_s, &host, &q_c, &q_s, &*shared);
    let sig = blake3_keyed(&host_secret(), &h);
    let reply = kex_ecdh_reply(&host, &q_s, &sig);
    io.write_all(&packet(&reply)).map_err(|e| e.to_string())?;
    Ok(derive(&*shared, &h, false, negotiated))
}

fn server_handshake_standard<S: Read + Write>(
    io: &mut S,
    client_version: &[u8],
    i_c: &[u8],
    i_s: &[u8],
    negotiated: Negotiated,
) -> Result<Sealed, String> {
    let init = read_packet(io)?;
    let q_c = parse_ecdh_init(&init)?;
    let x = X25519;
    let secret = server_secret();
    let q_s = x.pubkey_from_secret(&secret);
    let mut qc = [0u8; 32];
    qc.copy_from_slice(&q_c);
    let shared = x.dh(&secret, &qc).ok_or("SSH low-order point")?;
    let host = ssh_ed25519_host_key();
    let h = exchange_hash_sha256(client_version, IDENT, i_c, i_s, &host, &q_c, &q_s, &*shared);
    let sig = ssh_ed25519_signature(&h);
    io.write_all(&packet(&kex_ecdh_reply(&host, &q_s, &sig))).map_err(|e| e.to_string())?;
    io.write_all(&packet(&[MSG_NEWKEYS])).map_err(|e| e.to_string())?;
    let newkeys = read_packet(io)?;
    if newkeys.first() != Some(&MSG_NEWKEYS) {
        return Err("expected SSH_MSG_NEWKEYS".into());
    }
    Ok(derive_openssh(&*shared, &h, false, negotiated))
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

pub fn userauth_none(user: &str) -> Vec<u8> {
    let mut out = vec![MSG_USERAUTH_REQUEST];
    string(&mut out, user.as_bytes());
    string(&mut out, b"ssh-connection");
    string(&mut out, b"none");
    out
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
    let _ = writeln!(
        stdout,
        "ssh2: {user}@{host}:{port} kex {} hostkey {} cipher {}",
        sealed.negotiated.kex, sealed.negotiated.host_key, sealed.negotiated.cipher_c2s
    );
    if sealed.negotiated.mode == Mode::Standard {
        if let Err(e) = sealed.write(&mut stream, &userauth_none(&user)) {
            let _ = writeln!(stderr, "ssh2: {e}");
            return 1;
        }
        let mut authed = false;
        for _ in 0..4 {
            let reply = match sealed.read(&mut stream) {
                Ok(r) => r,
                Err(e) => {
                    let _ = writeln!(stderr, "ssh2: {e}");
                    return 1;
                }
            };
            match reply.first() {
                Some(&MSG_USERAUTH_SUCCESS) => {
                    authed = true;
                    break;
                }
                Some(&MSG_EXT_INFO) | Some(&MSG_GLOBAL_REQUEST) => continue,
                _ => break,
            }
        }
        if !authed {
            let _ = writeln!(stdout, "ssh2: transport negotiated; server requires authentication");
            return 1;
        }
    }
    let mut session = Session::new();
    session.state = State::Encrypted;
    let (local, open) = session.open(0, 1 << 20);
    if let Err(e) = sealed.write(&mut stream, &open) {
        let _ = writeln!(stderr, "ssh2: {e}");
        return 1;
    }
    if let Some(cmd) = a.operand(1) {
        let request = channel_request_exec(local, cmd);
        if let Err(e) = sealed.write(&mut stream, &request) {
            let _ = writeln!(stderr, "ssh2: {e}");
            return 1;
        }
        let mut reply = match sealed.read(&mut stream) {
            Ok(r) => r,
            Err(e) => {
                let _ = writeln!(stderr, "ssh2: {e}");
                return 1;
            }
        };
        while reply.first() == Some(&MSG_EXT_INFO) {
            reply = match sealed.read(&mut stream) {
                Ok(r) => r,
                Err(e) => {
                    let _ = writeln!(stderr, "ssh2: {e}");
                    return 1;
                }
            };
        }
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

    fn negotiated(mode: Mode) -> Negotiated {
        let (kex, host_key, cipher) = match mode {
            Mode::Standard => (KEX_ALG, HOSTKEY_ALG, CIPHER_ALG),
            Mode::R9 => (KEX_ALG_R9, HOSTKEY_ALG_R9, CIPHER_ALG_R9),
        };
        Negotiated {
            kex: kex.into(),
            host_key: host_key.into(),
            cipher_c2s: cipher.into(),
            cipher_s2c: cipher.into(),
            mac_c2s: MAC_ALG.into(),
            mac_s2c: MAC_ALG.into(),
            mode,
        }
    }

    #[test]
    fn kexinit_prefers_openssh_algorithms() {
        let k = KexInit::ours();
        let n = k.negotiate(&k).unwrap();
        assert_eq!(n.mode, Mode::Standard);
        assert_eq!(n.kex, KEX_ALG);
        assert_eq!(n.host_key, HOSTKEY_ALG);
        assert_eq!(n.cipher_c2s, CIPHER_ALG);
    }

    #[test]
    fn openssh_host_key_signs_and_verifies() {
        let h = [42u8; 32];
        let host = ssh_ed25519_host_key();
        let sig = ssh_ed25519_signature(&h);
        verify_ssh_ed25519(&host, &h, &sig).unwrap();
        let mut other = h;
        other[0] ^= 1;
        assert!(verify_ssh_ed25519(&host, &other, &sig).is_err());
    }

    #[test]
    fn openssh_chacha20_packets_round_trip() {
        let key: [u8; 64] = core::array::from_fn(|i| i as u8);
        for seq in [0u64, 1, 0x0102_0304] {
            let packet = openssh_seal(&key, seq, b"hello ssh").unwrap();
            let mut cursor = std::io::Cursor::new(packet);
            assert_eq!(openssh_open(&key, seq, &mut cursor).unwrap(), b"hello ssh");
        }
        let mut packet = openssh_seal(&key, 7, b"data").unwrap();
        let last = packet.len() - 1;
        packet[last] ^= 0xff;
        assert!(openssh_open(&key, 7, &mut std::io::Cursor::new(packet)).is_err());
    }

    #[test]
    fn r9_sealed_packets_round_trip() {
        let mut client = derive(&[3u8; 32], &[4u8; 32], true, negotiated(Mode::R9));
        let mut server = derive(&[3u8; 32], &[4u8; 32], false, negotiated(Mode::R9));
        let mut wire = Vec::new();
        client.write(&mut wire, b"r9 ping").unwrap();
        let mut input = std::io::Cursor::new(wire);
        assert_eq!(server.read(&mut input).unwrap(), b"r9 ping");
    }
}
