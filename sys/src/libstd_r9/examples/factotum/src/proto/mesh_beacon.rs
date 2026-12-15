//! `proto=mesh_beacon_sign` / `proto=mesh_beacon_verify` — the signed
//! `MeshBeaconV1` RPC seam (plan 06-12, DIST-09 prereq).
//!
//! `mesh_beacon_sign dom=<d>`: the client writes one 144-byte To-Be-Signed
//! body and reads `done <64-byte Ed25519 signature>` under
//! `"r9 mesh beacon sig"`.  The seed is the `mesh_id` key's `!sign`
//! private attribute (falling back to `!priv`).
//!
//! `mesh_beacon_verify dom=<d> [node=<node-hex>]`: the client writes one
//! 208-byte frame and reads `done ok`, `done revoked` or `done bad`.  The
//! verifier loads the peer's Ed25519 public key from `mesh_peer` (`sign=`
//! or `pub=`), checks the frame's domain hash against the local domain,
//! rejects a `cert_serial` asserted in the loaded `mesh_crl`
//! (inline or `/n/dom/<dom>/revoked.roar`), and verifies the signature.
//! When the peer key carries `cert=`, the certificate is verified against
//! the `mesh_ca` root and the same CRL before the beacon signature.

use crypto::cert::{
    CertFlags, CrlChecker, DalekEd25519, Ed25519Signer, Ed25519Verifier, MeshCert, RoaringCrl,
    hash_auth_domain,
};
use r9_cmdlib::quote;

use crate::env::Env;
use crate::keyring::{Key, zeroize_bytes};
use crate::proto::{ProtoKind, ProtoState};
use crate::rpc::{CoreCtx, FsState, Phase, RpcOutcome};

use super::noise_ik::{find_key, hex32, load_crl, unhex};

/// The `MeshBeaconV1` magic, body and signature lengths.
pub const BEACON_MAGIC: &[u8; 6] = b"R9MSH1";
pub const BEACON_TBS_LEN: usize = 144;
pub const BEACON_LEN: usize = 208;
/// The signature's domain separator.
pub const BEACON_SIGN_DOMAIN: &[u8] = b"r9 mesh beacon sig";

/// One running sign/verify request.
pub enum BeaconState {
    Sign {
        seed: [u8; 32],
        signature: Option<[u8; 64]>,
    },
    Verify {
        pubkey: [u8; 32],
        domain_hash: [u8; 16],
        crl: RoaringCrl,
        cert: Option<MeshCert>,
        ca_pub: Option<[u8; 32]>,
        epoch: u16,
        result: Option<&'static str>,
    },
}

impl core::fmt::Debug for BeaconState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Sign { .. } => f.write_str("BeaconState::Sign"),
            Self::Verify { .. } => f.write_str("BeaconState::Verify"),
        }
    }
}

impl Drop for BeaconState {
    fn drop(&mut self) {
        if let Self::Sign { seed, .. } = self {
            zeroize_bytes(seed);
        }
    }
}

pub fn phase_name(_phase: u8) -> Option<&'static str> {
    Some("mesh_beacon")
}

fn key_attr(key: &Key, name: &str) -> Option<[u8; 32]> {
    hex32(key.attr.find_val(name)).or_else(|| hex32(key.privattr.find_val(name)))
}

fn find_peer<E: Env>(ctx: &CoreCtx<'_, E>, dom: &str, node: &str) -> Option<Key> {
    let extra = if node.is_empty() { String::new() } else { format!("node={}", quote(node)) };
    find_key(ctx, ProtoKind::MeshPeer, dom, &extra)
}

pub fn init<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>) -> RpcOutcome {
    let attr = fss.attr.clone();
    let Some(dom) = attr.find_val("dom").map(str::to_string) else {
        return fss.fail(ctx, "mesh_beacon: dom not specified");
    };
    let name = fss.proto.map(ProtoKind::name).unwrap_or("");
    if name == "mesh_beacon_sign" {
        let Some(id) = find_key(ctx, ProtoKind::MeshId, &dom, "") else {
            return fss.fail(ctx, &format!("mesh_beacon_sign: no mesh_id key for dom {dom}"));
        };
        let Some(seed) = key_attr(&id, "!sign").or_else(|| key_attr(&id, "!priv")) else {
            return fss.fail(ctx, "mesh_beacon_sign: mesh_id has no !sign/!priv seed");
        };
        fss.ps = Some(ProtoState::MeshBeaconSign(BeaconState::Sign { seed, signature: None }));
        fss.phase = Phase::Proto(0);
        return RpcOutcome::Ok;
    }

    let node = attr.find_val("node").unwrap_or("").to_string();
    let Some(peer) = find_peer(ctx, &dom, &node) else {
        return fss.fail(ctx, &format!("mesh_beacon_verify: no mesh_peer key for dom {dom}"));
    };
    let Some(pubkey) = key_attr(&peer, "sign").or_else(|| key_attr(&peer, "pub")) else {
        return fss.fail(ctx, "mesh_beacon_verify: mesh_peer has no sign/pub key");
    };
    let cert = match peer.attr.find_val("cert") {
        Some(hex) => match unhex(hex).and_then(|b| MeshCert::from_bytes(&b).ok()) {
            Some(cert) => Some(cert),
            None => return fss.fail(ctx, "mesh_beacon_verify: peer cert is malformed"),
        },
        None => None,
    };
    let (crl, ca_pub, epoch) = if let Some(ca) = find_key(ctx, ProtoKind::MeshCa, &dom, "") {
        let Some(ca_pub) = hex32(ca.attr.find_val("pub")) else {
            return fss.fail(ctx, "mesh_beacon_verify: mesh_ca has no valid pub");
        };
        let epoch = ca
            .attr
            .find_val("epoch")
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(0);
        let crl = match load_crl(ctx, &dom, &ca_pub) {
            Ok(crl) => crl,
            Err(e) => return fss.fail(ctx, &format!("mesh_beacon_verify: {e}")),
        };
        (crl, Some(ca_pub), epoch)
    } else {
        if cert.is_some() {
            return fss.fail(ctx, "mesh_beacon_verify: peer cert requires mesh_ca");
        }
        let crl = match load_crl(ctx, &dom, &[0u8; 32]) {
            Ok(crl) => crl,
            Err(e) => return fss.fail(ctx, &format!("mesh_beacon_verify: {e}")),
        };
        (crl, None, 0)
    };
    fss.ps = Some(ProtoState::MeshBeaconVerify(BeaconState::Verify {
        pubkey,
        domain_hash: hash_auth_domain(&dom),
        crl,
        cert,
        ca_pub,
        epoch,
        result: None,
    }));
    fss.phase = Phase::Proto(0);
    RpcOutcome::Ok
}

pub fn read<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, out: &mut [u8]) -> RpcOutcome {
    let Some(ps) = fss.ps.as_mut() else {
        return fss.fail(ctx, "mesh_beacon: no state");
    };
    match ps {
        ProtoState::MeshBeaconSign(BeaconState::Sign { signature, .. }) => {
            let Some(sig) = signature.as_ref() else {
                return fss.phase_error("read");
            };
            let need = 5 + sig.len();
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let sig = signature.take().expect("checked Some above");
            let mut msg = Vec::with_capacity(need);
            msg.extend_from_slice(b"done ");
            msg.extend_from_slice(&sig);
            fss.phase = Phase::Established;
            copy_out(out, &msg)
        }
        ProtoState::MeshBeaconVerify(BeaconState::Verify { result, .. }) => {
            let Some(text) = result.as_ref() else {
                return fss.phase_error("read");
            };
            let need = 5 + text.len();
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let text = result.take().expect("checked Some above");
            let mut msg = Vec::with_capacity(need);
            msg.extend_from_slice(b"done ");
            msg.extend_from_slice(text.as_bytes());
            fss.phase = Phase::Established;
            copy_out(out, &msg)
        }
        _ => fss.phase_error("read"),
    }
}

pub fn write<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, data: &[u8]) -> RpcOutcome {
    let Some(ps) = fss.ps.as_mut() else {
        return fss.fail(ctx, "mesh_beacon: no state");
    };
    match ps {
        ProtoState::MeshBeaconSign(BeaconState::Sign { seed, signature }) => {
            if data.len() != BEACON_TBS_LEN || signature.is_some() {
                return fss.phase_error("write");
            }
            *signature = Some(DalekEd25519.sign(seed, BEACON_SIGN_DOMAIN, data));
            fss.phase = Phase::Proto(1);
            RpcOutcome::Ok
        }
        ProtoState::MeshBeaconVerify(BeaconState::Verify {
            pubkey,
            domain_hash,
            crl,
            cert,
            ca_pub,
            epoch,
            result,
        }) => {
            if data.len() != BEACON_LEN || result.is_some() {
                return fss.phase_error("write");
            }
            *result = Some(verify_frame(
                pubkey,
                domain_hash,
                crl,
                cert.as_ref(),
                ca_pub.as_ref(),
                *epoch,
                data,
            ));
            fss.phase = Phase::Proto(1);
            RpcOutcome::Ok
        }
        _ => fss.phase_error("write"),
    }
}

#[allow(clippy::too_many_arguments)]
fn verify_frame(
    pubkey: &[u8; 32],
    domain_hash: &[u8; 16],
    crl: &RoaringCrl,
    cert: Option<&MeshCert>,
    ca_pub: Option<&[u8; 32]>,
    epoch: u16,
    frame: &[u8],
) -> &'static str {
    if &frame[0..6] != BEACON_MAGIC || u16::from_le_bytes([frame[6], frame[7]]) != 1 {
        return "bad";
    }
    if frame[34..50] != domain_hash[..] {
        return "bad";
    }
    let serial = u32::from_le_bytes([frame[90], frame[91], frame[92], frame[93]]);
    if crl.is_serial_revoked(serial) {
        return "revoked";
    }
    if let Some(cert) = cert {
        let Some(ca_pub) = ca_pub else {
            return "bad";
        };
        if frame[18..34] != cert.node_id[..] || serial != cert.serial_id() {
            return "bad";
        }
        if crl.is_serial_revoked(cert.serial_id())
            || (cert.principal_uid() != 0 && crl.is_principal_revoked(cert.principal_uid()))
            || cert.valid_from_epoch() < crl.min_valid_epoch()
        {
            return "revoked";
        }
        if cert
            .verify(
                &DalekEd25519,
                crl,
                domain_hash,
                ca_pub,
                CertFlags::NODE,
                epoch,
                None,
            )
            .is_err()
        {
            return "bad";
        }
    }
    let mut sig = [0u8; 64];
    sig.copy_from_slice(&frame[BEACON_TBS_LEN..BEACON_LEN]);
    if DalekEd25519.verify_strict(pubkey, BEACON_SIGN_DOMAIN, &frame[..BEACON_TBS_LEN], &sig) {
        "ok"
    } else {
        "bad"
    }
}

fn copy_out(out: &mut [u8], bytes: &[u8]) -> RpcOutcome {
    if out.len() < bytes.len() {
        return RpcOutcome::Toosmall(bytes.len());
    }
    out[..bytes.len()].copy_from_slice(bytes);
    RpcOutcome::OkBytes(bytes.len())
}
