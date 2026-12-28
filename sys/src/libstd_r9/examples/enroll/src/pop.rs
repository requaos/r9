//! The gateway's half of proof of possession.
//!
//! The gateway runs the authenticated `noise_ik` server through its own
//! factotum.  Only a client holding the private key the new certificate binds
//! can complete Message 1, and factotum verifies the canonical credential
//! against the domain's `mesh_ca` and CRL before it signs the grant.  From that
//! grant this responder builds the canonical 100-byte `R9POP\0\0\0` confirmation
//! under enrollsrv's notification key and hands it to the [`PopSink`]
//! (enrollsrv's `/mnt/enroll/pop`).  Message 2 leaves only once enrollsrv has
//! taken the record.

use std::io::{Read, Write};
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crypto::identity::Domain;
use crypto::mac::blake3_keyed;
use enrollsrv::issue::wire::{POP_CONFIRM_LABEL, POP_LEN, POP_MAGIC};
use meshsession::ninep::AuthenticatedClientIdentity;
use meshsession::RpcLine;

use crate::POP_SERVICE;

/// Where a proof record goes.
pub trait PopSink {
    fn submit(&mut self, record: &[u8; POP_LEN]) -> Result<(), String>;
}

/// enrollsrv over 9P on a stream.
pub struct NinepPop<S: Read + Write>(pub Option<S>);

impl<S: Read + Write> PopSink for NinepPop<S> {
    fn submit(&mut self, record: &[u8; POP_LEN]) -> Result<(), String> {
        let stream = self.0.take().ok_or("the pop connection is spent")?;
        crate::ninep_exchange(stream, "pop", record, false).map(|_| ())
    }
}

/// A mounted enrollsrv (`/mnt/enroll/pop`).
pub struct FilePop(pub String);

impl PopSink for FilePop {
    fn submit(&mut self, record: &[u8; POP_LEN]) -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&self.0)
            .map_err(|e| format!("{}: {e}", self.0))?;
        f.write_all(record).map_err(|e| format!("{}: {e}", self.0))
    }
}

/// The canonical confirmation record for a verified grant, MACed under `notify_key`.
pub fn record(
    dom: &str,
    id: &AuthenticatedClientIdentity,
    notify_key: &[u8; 32],
) -> [u8; POP_LEN] {
    let mut rec = [0u8; POP_LEN];
    rec[..8].copy_from_slice(POP_MAGIC);
    rec[8..24].copy_from_slice(&Domain::from_name(dom).0);
    rec[24..40].copy_from_slice(id.issuer_id.as_bytes());
    rec[40..48].copy_from_slice(&id.serial.get().to_le_bytes());
    rec[48..56].copy_from_slice(&id.principal_uid.to_le_bytes());
    rec[56..58].copy_from_slice(&id.server_epoch.to_le_bytes());
    rec[64..80].copy_from_slice(&id.peer_node_id.0);
    let mut message = POP_CONFIRM_LABEL.to_vec();
    message.extend_from_slice(&rec[..80]);
    let mac = blake3_keyed(notify_key, &message);
    rec[80..].copy_from_slice(&mac[..20]);
    rec
}

/// What the responder proved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proved {
    pub serial: u64,
    pub principal_uid: u64,
    pub node_id: [u8; 16],
}

/// Serve one proof-of-possession call on `stream`.
pub fn serve<S: Read + Write, R: RpcLine, P: PopSink>(
    stream: &mut S,
    rpc: R,
    dom: &str,
    notify_key: &[u8; 32],
    sink: &mut P,
) -> Result<Proved, String> {
    let stop = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(60);
    let exchange = meshsession::segmented::Exchange::new(&mut *stream, deadline, &stop);
    let rpc = meshsession::line_rpc(rpc, 4096).map_err(str::to_string)?;
    let mut proved = None;
    let params = format!("profile={dom}");
    exchange.raw_server(|service, user, msg1| {
        if service != POP_SERVICE || user != "enroll" {
            return Err("wrong enrollment service or user".into());
        }
        let (msg2, done) = rpc.server(&params, msg1)?;
        let id = meshsession::segmented::server_done_identity(&done)?;
        sink.submit(&record(dom, &id, notify_key))
            .map_err(|e| format!("enrollsrv refused: {e}"))?;
        proved = Some(Proved {
            serial: id.serial.get(),
            principal_uid: id.principal_uid,
            node_id: id.peer_node_id.0,
        });
        Ok((msg2, ()))
    })?;
    proved.ok_or_else(|| "no proof".to_string())
}
