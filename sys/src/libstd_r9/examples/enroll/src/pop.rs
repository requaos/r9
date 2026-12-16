//! The gateway's half of proof of possession
//! (`docs/enrollsrv-claim-responder-design.md` §6).
//!
//! The gateway runs the `noise_ik` server through its own factotum.  Only a
//! client holding the private key the new certificate binds can complete
//! Message 1 (`es`, `ss`), and factotum verifies the certificate against the
//! domain's `mesh_ca` and CRL before it signs the grant.  From that grant
//! this responder builds the 56-byte `PopProofRecord` under enrollsrv's
//! notification key and hands it to the [`PopSink`] (enrollsrv's
//! `/mnt/enroll/pop`).  Message 2 leaves only once enrollsrv has taken the
//! record, so a client that finishes the handshake knows its certificate is
//! `ACTIVE`.  Node and user certificates are both admitted: this is the
//! enrollment check, not a login.

use std::io::{Read, Write};

use enrollsrv::wire_bundle::PopProofRecord;
use meshsession::ninep::AuthenticatedClientIdentity;
use meshsession::{RpcLine, ServerFactotum};

use crate::POP_SERVICE;

/// Where a proof record goes.
pub trait PopSink {
    fn submit(&mut self, record: &[u8; 56]) -> Result<(), String>;
}

/// enrollsrv over 9P on a stream.
pub struct NinepPop<S: Read + Write>(pub Option<S>);

impl<S: Read + Write> PopSink for NinepPop<S> {
    fn submit(&mut self, record: &[u8; 56]) -> Result<(), String> {
        let stream = self.0.take().ok_or("the pop connection is spent")?;
        crate::ninep_exchange(stream, "pop", record, false).map(|_| ())
    }
}

/// A mounted enrollsrv (`/mnt/enroll/pop`).
pub struct FilePop(pub String);

impl PopSink for FilePop {
    fn submit(&mut self, record: &[u8; 56]) -> Result<(), String> {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&self.0)
            .map_err(|e| format!("{}: {e}", self.0))?;
        f.write_all(record).map_err(|e| format!("{}: {e}", self.0))
    }
}

/// The record for a verified grant, MACed under `notify_key`.
pub fn record(id: &AuthenticatedClientIdentity, notify_key: &[u8; 32]) -> [u8; 56] {
    let mut rec = PopProofRecord {
        serial_id: id.leaf_serial,
        principal_uid: id.principal_uid,
        verified_at_epoch: id.server_epoch,
        reserved: 0,
        node_id: id.peer_node_id,
        gateway_pop_mac: [0u8; 20],
    };
    let encoded = rec.to_bytes();
    let mut first = [0u8; 32];
    first.copy_from_slice(&encoded[..32]);
    rec.gateway_pop_mac = PopProofRecord::compute_mac(notify_key, &first);
    rec.to_bytes()
}

/// What the responder proved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Proved {
    pub serial: u32,
    pub principal_uid: u32,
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
    let mut proved = None;
    let mut factotum = ServerFactotum::new(rpc);
    meshsession::raw::server_with(
        stream,
        &mut factotum,
        dom,
        POP_SERVICE,
        false,
        None,
        |id, _, _| {
            sink.submit(&record(id, notify_key)).map_err(|e| format!("enrollsrv refused: {e}"))?;
            proved = Some(Proved {
                serial: id.leaf_serial,
                principal_uid: id.principal_uid,
                node_id: id.peer_node_id,
            });
            Ok(id.principal_uid.to_string())
        },
    )?;
    proved.ok_or_else(|| "no proof".to_string())
}
