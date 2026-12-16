//! `proto=noise_ik` over factotum's rpc file, both roles.
//!
//! The conversation is factotum's own (`factotum/src/proto/noise_ik.rs`):
//! `start` → `ok`; the client's `read` → `ok write <Msg1>`; the peer's
//! message goes in as `write <msg>` → `ok`; the server's `read` →
//! `ok write <Msg2>`; the last `read` → `ok done <...>`, 80 bytes at both
//! ends.  The server then asks `attr` for the grant factotum verified
//! (`peeruid= peerserial= peermask= peerflags= peerepoch=`).

#![forbid(unsafe_code)]

use std::io::{Read, Write};

use crypto::noise_ik::{MSG1_LEN, MSG2_LEN};

use crate::ninep::{AuthenticatedClientIdentity, FactotumRpc};

/// The `done` after `ok done `, the same at both ends.
pub const CLIENT_DONE_LEN: usize = 32 + 32 + 16;
/// The server's `done`.
pub const SERVER_DONE_LEN: usize = CLIENT_DONE_LEN;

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

fn read_write<R: RpcLine>(rpc: &mut R, len: usize, what: &str) -> Result<Vec<u8>, String> {
    let reply = rpc.rpc(b"read")?;
    match reply.strip_prefix(b"ok write ") {
        Some(msg) if msg.len() == len => Ok(msg.to_vec()),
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

/// The verified peer's grant in factotum's `attr` reply.
struct PeerGrant {
    uid: u32,
    serial: u32,
    mask: u64,
    flags: u8,
    epoch: u16,
}

impl PeerGrant {
    fn parse(line: &str) -> Result<PeerGrant, String> {
        let field = |name: &str| -> Result<&str, String> {
            line.split_whitespace()
                .find_map(|w| w.strip_prefix(name).and_then(|v| v.strip_prefix('=')))
                .ok_or_else(|| format!("factotum attr: no {name}"))
        };
        let bad = |name: &str| format!("factotum attr: bad {name}");
        let mask = field("peermask")?;
        Ok(PeerGrant {
            uid: field("peeruid")?.parse().map_err(|_| bad("peeruid"))?,
            serial: field("peerserial")?.parse().map_err(|_| bad("peerserial"))?,
            mask: u64::from_str_radix(mask.trim_start_matches("0x"), 16)
                .map_err(|_| bad("peermask"))?,
            flags: field("peerflags")?.parse().map_err(|_| bad("peerflags"))?,
            epoch: field("peerepoch")?.parse().map_err(|_| bad("peerepoch"))?,
        })
    }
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

impl<R: RpcLine> FactotumRpc for ServerFactotum<R> {
    fn start_server(&mut self, domain: &str) -> Result<(), String> {
        check_domain(domain)?;
        expect_ok(
            &mut self.rpc,
            format!("start proto=noise_ik role=server dom={domain}").as_bytes(),
            "start",
        )
    }

    fn write_msg1(&mut self, msg1: &[u8; MSG1_LEN]) -> Result<[u8; MSG2_LEN], String> {
        expect_ok(&mut self.rpc, &write_line(msg1), "Msg1")?;
        let msg2 = read_write(&mut self.rpc, MSG2_LEN, "Msg2")?;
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
        wipe(&mut raw);
        let attr = self.rpc.rpc(b"attr");
        let grant = attr.and_then(|reply| match reply.strip_prefix(b"ok ") {
            Some(line) => PeerGrant::parse(&String::from_utf8_lossy(line)),
            None => Err(refusal("attr", &reply)),
        });
        let grant = match grant {
            Ok(g) => g,
            Err(e) => {
                wipe(&mut secret);
                return Err(e);
            }
        };
        let identity = AuthenticatedClientIdentity {
            cap_token,
            peer_node_id,
            principal_uid: grant.uid,
            leaf_serial: grant.serial,
            delegated_parent_serial: 0,
            delegated_parent_uid: 0,
            groups_mask: grant.mask,
            server_epoch: grant.epoch,
            cert_flags: grant.flags,
        };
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
    /// `start proto=noise_ik role=client <params>` and Message 1.
    fn start_client(&mut self, params: &str) -> Result<[u8; MSG1_LEN], String>;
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
    fn start_client(&mut self, params: &str) -> Result<[u8; MSG1_LEN], String> {
        if params.bytes().any(|b| b == 0 || b == b'\n') {
            return Err("bad key pattern".to_string());
        }
        let line = format!("start proto=noise_ik role=client {params}");
        expect_ok(&mut self.rpc, line.trim_end().as_bytes(), "start")?;
        let msg1 = read_write(&mut self.rpc, MSG1_LEN, "Msg1")?;
        msg1.try_into().map_err(|_| "malformed Msg1 length".to_string())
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
        let attr = b"ok proto=noise_ik role=server dom=lab.r9 peeruid=1001 peerserial=701 \
                     peermask=0x5 peerflags=3 peerepoch=4 peeruser=alice";
        let script = Script(VecDeque::from([
            (b"start proto=noise_ik role=server dom=lab.r9".to_vec(), b"ok".to_vec()),
            (b"write ".to_vec(), b"ok".to_vec()),
            (b"read".to_vec(), reply(b"ok write ", &[7; MSG2_LEN])),
            (b"read".to_vec(), reply(b"ok done ", &done)),
            (b"attr".to_vec(), attr.to_vec()),
        ]));
        let mut f = ServerFactotum::new(script);
        f.start_server("lab.r9").unwrap();
        assert_eq!(f.write_msg1(&[1; MSG1_LEN]).unwrap(), [7; MSG2_LEN]);
        let (secret, id) = f.read_done().unwrap();
        assert_eq!(secret, [0x11; 32]);
        assert_eq!(id.cap_token, [0x22; 32]);
        assert_eq!((id.principal_uid, id.leaf_serial), (1001, 701));
        assert_eq!(id.peer_node_id, [0x33; 16]);
        assert_eq!((id.groups_mask, id.server_epoch, id.cert_flags), (5, 4, 3));
    }

    #[test]
    fn a_short_server_done_is_refused() {
        let script = Script(VecDeque::from([(b"read".to_vec(), reply(b"ok done ", &[0; 79]))]));
        assert!(ServerFactotum::new(script).read_done().is_err());
        let script = Script(VecDeque::from([
            (b"read".to_vec(), reply(b"ok done ", &[0; 80])),
            (b"attr".to_vec(), b"ok proto=noise_ik peeruid=1".to_vec()),
        ]));
        assert!(ServerFactotum::new(script).read_done().is_err(), "a grant without its serial");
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
