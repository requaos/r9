//! `proto=noise_ik` over factotum's rpc file, both roles.
//!
//! The conversation is factotum's own (`factotum/src/proto/noise_ik.rs`):
//! `start` → `ok`; the client's `read` → `ok write <Msg1>`; the peer's
//! message goes in as `write <msg>` → `ok`; the server's `read` →
//! `ok write <Msg2>`; the last `read` → `ok done <...>`.  The server's
//! `done` carries the grant after the 80 bytes both ends share.

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::noise_ik::{MSG1_LEN, MSG1_MAX_LEN, MSG2_LEN};

use crate::ninep::{AuthenticatedClientIdentity, FactotumPeer, FactotumRpc};

/// The server `done` after `ok done `: 80 shared bytes and the 26-byte grant.
pub const SERVER_DONE_LEN: usize = 32 + 32 + 16 + 4 * 4 + 8 + 2 + 1;
/// The client `done` after `ok done `.
pub const CLIENT_DONE_LEN: usize = 32 + 32 + 16;

/// One rpc exchange: a request line and factotum's reply.
pub trait RpcLine {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String>;
}

impl<T: RpcLine + ?Sized> RpcLine for Box<T> {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        (**self).rpc(line)
    }
}

/// The rpc file: each request one write, each reply one read.
pub struct FileRpc<F: Read + Write> {
    file: F,
}

impl<F: Read + Write> FileRpc<F> {
    pub fn new(file: F) -> Self {
        Self { file }
    }
}

impl FileRpc<std::fs::File> {
    /// Open the rpc file at `path`.
    pub fn open(path: &str) -> Result<Self, String> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("{path}: {e}"))?;
        Ok(Self { file })
    }
}

impl<F: Read + Write> RpcLine for FileRpc<F> {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        self.file.write_all(line).map_err(|e| format!("factotum rpc write: {e}"))?;
        let mut buf = vec![0u8; 4096];
        let n = self.file.read(&mut buf).map_err(|e| format!("factotum rpc read: {e}"))?;
        buf.truncate(n);
        Ok(buf)
    }
}

fn wipe(buf: &mut [u8]) {
    buf.fill(0);
    core::hint::black_box(&buf);
}

fn refusal(what: &str, reply: &[u8]) -> String {
    let text = String::from_utf8_lossy(reply);
    let text = text.strip_prefix("error ").unwrap_or(&text);
    format!("factotum {what}: {text}")
}

fn expect_ok<R: RpcLine>(rpc: &mut R, line: &[u8], what: &str) -> Result<(), String> {
    let reply = rpc.rpc(line)?;
    if reply != b"ok" {
        return Err(refusal(what, &reply));
    }
    Ok(())
}

fn write_line(msg: &[u8]) -> Vec<u8> {
    let mut line = Vec::with_capacity(6 + msg.len());
    line.extend_from_slice(b"write ");
    line.extend_from_slice(msg);
    line
}

fn read_write<R: RpcLine>(
    rpc: &mut R,
    len: core::ops::RangeInclusive<usize>,
    what: &str,
) -> Result<Vec<u8>, String> {
    let reply = rpc.rpc(b"read")?;
    match reply.strip_prefix(b"ok write ") {
        Some(msg) if len.contains(&msg.len()) => Ok(msg.to_vec()),
        _ => Err(refusal(what, &reply)),
    }
}

fn read_done<R: RpcLine>(rpc: &mut R, len: usize) -> Result<Vec<u8>, String> {
    let mut reply = rpc.rpc(b"read")?;
    let out = match reply.strip_prefix(b"ok done ") {
        Some(done) if done.len() >= len => Ok(done[..len].to_vec()),
        _ => Err(refusal("done", &reply)),
    };
    wipe(&mut reply);
    out
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// The responder half for [`crate::bootstrap_srv::run_responder_phase1`].
pub struct ServerFactotum<R: RpcLine> {
    rpc: R,
}

impl<R: RpcLine> ServerFactotum<R> {
    pub fn new(rpc: R) -> Self {
        Self { rpc }
    }
}

/// Factotum's words for a domain the start line can carry.
fn check_domain(domain: &str) -> Result<(), String> {
    if domain.is_empty()
        || domain
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'\'' || b == b'"')
    {
        return Err("invalid auth domain".to_string());
    }
    Ok(())
}

/// The `authinfo` reply's four length-prefixed strings (Plan 9 `convM2AI`).
fn authinfo_fields(wire: &[u8]) -> Option<[Vec<u8>; 4]> {
    let mut at = 0;
    let mut next = || {
        let n = u16::from_le_bytes([*wire.get(at)?, *wire.get(at + 1)?]) as usize;
        let field = wire.get(at + 2..at + 2 + n)?.to_vec();
        at += 2 + n;
        Some(field)
    };
    Some([next()?, next()?, next()?, next()?])
}

impl<R: RpcLine> FactotumRpc for ServerFactotum<R> {
    fn start_server(&mut self, domain: &str) -> Result<(), String> {
        self.start_server_need(domain, false)
    }

    fn start_server_need(&mut self, domain: &str, need_user: bool) -> Result<(), String> {
        check_domain(domain)?;
        let need = if need_user { " need=user" } else { "" };
        expect_ok(
            &mut self.rpc,
            format!("start proto=noise_ik role=server dom={domain}{need}").as_bytes(),
            "start",
        )
    }

    fn peer(&mut self) -> Result<FactotumPeer, String> {
        let mut reply = self.rpc.rpc(b"authinfo")?;
        let mut peer = FactotumPeer::default();
        if let Some(wire) = reply.strip_prefix(b"ok ") {
            let [cuid, _suid, cap, mut secret] =
                authinfo_fields(wire).ok_or("factotum authinfo: malformed")?;
            wipe(&mut secret);
            peer.name = Some(String::from_utf8(cuid).map_err(|_| "factotum authinfo: name")?);
            peer.cap = String::from_utf8(cap).unwrap_or_default();
        } else if reply != b"error no authinfo available" {
            let why = refusal("authinfo", &reply);
            wipe(&mut reply);
            return Err(why);
        }
        wipe(&mut reply);
        let attr = self.rpc.rpc(b"attr")?;
        let attr = String::from_utf8_lossy(&attr);
        peer.groups = attr
            .split_whitespace()
            .find_map(|w| w.strip_prefix("peergroups="))
            .unwrap_or("")
            .trim_matches('\'')
            .to_string();
        Ok(peer)
    }

    fn write_msg1(&mut self, msg1: &[u8]) -> Result<[u8; MSG2_LEN], String> {
        expect_ok(&mut self.rpc, &write_line(msg1), "Msg1")?;
        let msg2 = read_write(&mut self.rpc, MSG2_LEN..=MSG2_LEN, "Msg2")?;
        msg2.try_into().map_err(|_| "malformed Msg2 length".to_string())
    }

    fn read_done(&mut self) -> Result<([u8; 32], AuthenticatedClientIdentity), String> {
        let mut raw = read_done(&mut self.rpc, SERVER_DONE_LEN)?;
        let mut secret = [0u8; 32];
        secret.copy_from_slice(&raw[..32]);
        let mut cap_token = [0u8; 32];
        cap_token.copy_from_slice(&raw[32..64]);
        let mut peer_node_id = [0u8; 16];
        peer_node_id.copy_from_slice(&raw[64..80]);
        let g = &raw[80..];
        let identity = AuthenticatedClientIdentity {
            cap_token,
            peer_node_id,
            principal_uid: le32(&g[0..4]),
            leaf_serial: le32(&g[4..8]),
            delegated_parent_serial: le32(&g[8..12]),
            delegated_parent_uid: le32(&g[12..16]),
            groups_mask: u64::from_le_bytes(g[16..24].try_into().expect("8")),
            server_epoch: u16::from_le_bytes([g[24], g[25]]),
            cert_flags: g[26],
        };
        wipe(&mut raw);
        Ok((secret, identity))
    }
}

/// What the initiator's factotum hands back.
pub struct ClientDone {
    pub session_secret: [u8; 32],
    pub cap_token: [u8; 32],
    pub peer_node_id: [u8; 16],
}

impl Drop for ClientDone {
    fn drop(&mut self) {
        wipe(&mut self.session_secret);
        wipe(&mut self.cap_token);
    }
}

/// The initiator's factotum, for the `cpu` client.
pub trait InitiatorFactotum {
    /// `start proto=noise_ik role=client <params>` and Message 1 (longer
    /// than 296 bytes when the key presents a delegated issuer).
    fn start_client(&mut self, params: &str) -> Result<Vec<u8>, String>;
    /// Message 2 in, the session out.
    fn finish(&mut self, msg2: &[u8; MSG2_LEN]) -> Result<ClientDone, String>;
}

/// [`InitiatorFactotum`] over an rpc conversation.
pub struct ClientFactotum<R: RpcLine> {
    rpc: R,
}

impl<R: RpcLine> ClientFactotum<R> {
    pub fn new(rpc: R) -> Self {
        Self { rpc }
    }
}

impl<R: RpcLine> InitiatorFactotum for ClientFactotum<R> {
    fn start_client(&mut self, params: &str) -> Result<Vec<u8>, String> {
        if params.bytes().any(|b| b == 0 || b == b'\n') {
            return Err("bad key pattern".to_string());
        }
        let line = format!("start proto=noise_ik role=client {params}");
        expect_ok(&mut self.rpc, line.trim_end().as_bytes(), "start")?;
        read_write(&mut self.rpc, MSG1_LEN..=MSG1_MAX_LEN, "Msg1")
    }

    fn finish(&mut self, msg2: &[u8; MSG2_LEN]) -> Result<ClientDone, String> {
        expect_ok(&mut self.rpc, &write_line(msg2), "Msg2")?;
        let mut raw = read_done(&mut self.rpc, CLIENT_DONE_LEN)?;
        let mut done =
            ClientDone { session_secret: [0; 32], cap_token: [0; 32], peer_node_id: [0; 16] };
        done.session_secret.copy_from_slice(&raw[..32]);
        done.cap_token.copy_from_slice(&raw[32..64]);
        done.peer_node_id.copy_from_slice(&raw[64..80]);
        wipe(&mut raw);
        Ok(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Script(VecDeque<(Vec<u8>, Vec<u8>)>);

    impl RpcLine for Script {
        fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
            let (want, reply) = self.0.pop_front().ok_or("script exhausted")?;
            if !line.starts_with(&want) {
                return Err(format!("unexpected {}", String::from_utf8_lossy(line)));
            }
            Ok(reply)
        }
    }

    fn reply(prefix: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = prefix.to_vec();
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn the_server_reads_factotums_grant() {
        let mut done = vec![0x11; 32];
        done.extend_from_slice(&[0x22; 32]);
        done.extend_from_slice(&[0x33; 16]);
        for word in [1001u32, 701, 501, 1006] {
            done.extend_from_slice(&word.to_le_bytes());
        }
        done.extend_from_slice(&5u64.to_le_bytes());
        done.extend_from_slice(&4u16.to_le_bytes());
        done.push(3);
        let script = Script(VecDeque::from([
            (b"start proto=noise_ik role=server dom=lab.r9".to_vec(), b"ok".to_vec()),
            (b"write ".to_vec(), b"ok".to_vec()),
            (b"read".to_vec(), reply(b"ok write ", &[7; MSG2_LEN])),
            (b"read".to_vec(), reply(b"ok done ", &done)),
        ]));
        let mut f = ServerFactotum::new(script);
        f.start_server("lab.r9").unwrap();
        assert_eq!(f.write_msg1(&[1; MSG1_LEN]).unwrap(), [7; MSG2_LEN]);
        let (secret, id) = f.read_done().unwrap();
        assert_eq!(secret, [0x11; 32]);
        assert_eq!(id.cap_token, [0x22; 32]);
        assert_eq!((id.principal_uid, id.leaf_serial), (1001, 701));
        assert_eq!((id.delegated_parent_serial, id.delegated_parent_uid), (501, 1006));
        assert_eq!((id.groups_mask, id.server_epoch, id.cert_flags), (5, 4, 3));
    }

    #[test]
    fn a_short_server_done_is_refused() {
        let script = Script(VecDeque::from([(b"read".to_vec(), reply(b"ok done ", &[0; 80]))]));
        assert!(ServerFactotum::new(script).read_done().is_err());
        assert!(ServerFactotum::new(Script(VecDeque::new())).start_server("bad dom").is_err());
    }

    #[test]
    fn the_client_relays_both_messages() {
        let mut done = vec![0x44; 32];
        done.extend_from_slice(&[0x55; 32]);
        done.extend_from_slice(&[0x66; 16]);
        let script = Script(VecDeque::from([
            (b"start proto=noise_ik role=client dom=lab.r9 node=ab".to_vec(), b"ok".to_vec()),
            (b"read".to_vec(), reply(b"ok write ", &[9; MSG1_LEN])),
            (b"write ".to_vec(), b"ok".to_vec()),
            (b"read".to_vec(), reply(b"ok done ", &done)),
        ]));
        let mut f = ClientFactotum::new(script);
        assert_eq!(f.start_client("dom=lab.r9 node=ab").unwrap(), [9; MSG1_LEN]);
        let done = f.finish(&[3; MSG2_LEN]).unwrap();
        assert_eq!(done.session_secret, [0x44; 32]);
        assert_eq!(done.cap_token, [0x55; 32]);
        assert_eq!(done.peer_node_id, [0x66; 16]);
    }

    #[test]
    fn factotums_refusal_is_reported() {
        let script = Script(VecDeque::from([(
            b"start".to_vec(),
            b"error noise_ik: no mesh_peer key for node ab".to_vec(),
        )]));
        let err = ClientFactotum::new(script).start_client("dom=x node=ab").unwrap_err();
        assert_eq!(err, "factotum start: noise_ik: no mesh_peer key for node ab");
    }
}
