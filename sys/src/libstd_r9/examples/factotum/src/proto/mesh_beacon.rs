//! `proto=mesh_beacon_sign` / `proto=mesh_beacon_verify` — canonical
//! `MeshBeacon` signing and verification RPCs.
//!
//! Signing requires exactly one enabled certified `mesh_id` for the domain
//! whose leaf reference and node ID match the canonical TBS, whose stored
//! `!sign` seed matches the certificate-bound Ed25519 key, and whose live
//! chain, root pin, fresh CRL and epoch verify. There is no `!priv` fallback.
//!
//! Verification resolves the exact canonical stored peer credential by full
//! leaf reference and node ID, requires the independently pinned root and a
//! fresh complete canonical CRL, verifies the full chain and revocations, and
//! verifies the signature under the certificate-bound key.

use crypto::beacon::{BEACON_SIG_LEN, BEACON_SIGN_LABEL, BeaconKeyPop, MeshBeacon};
use crypto::identity::{
    CredentialError, Domain, IssuerId, NodeId, ParsedCredential, Serial,
};
use crypto::key::{DalekEd25519, Ed25519Signer};

use crate::crlview;
use crate::env::Env;
use crate::keyring::{Key, zeroize_bytes};
use crate::meshkey::{self, PENDING_ROLE};
use crate::proto::{ProtoKind, ProtoState};
use crate::rpc::{CoreCtx, FsState, Phase, RpcOutcome};

/// One running sign/verify request.
pub enum BeaconState {
    Sign {
        dom: String,
        signature: Option<[u8; 64]>,
    },
    Verify {
        dom: String,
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

pub fn phase_name(_phase: u8) -> Option<&'static str> {
    Some("mesh_beacon")
}

struct SeedGuard([u8; 32]);

impl Drop for SeedGuard {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.0);
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn init<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>) -> RpcOutcome {
    let attr = fss.attr.clone();
    let Some(dom) = attr.find_val("dom").map(str::to_string) else {
        return fss.fail(ctx, "mesh_beacon: dom not specified");
    };
    let name = fss.proto.map(ProtoKind::name).unwrap_or("");
    if name == "mesh_beacon_sign" {
        fss.ps = Some(ProtoState::MeshBeaconSign(BeaconState::Sign {
            dom,
            signature: None,
        }));
    } else {
        fss.ps = Some(ProtoState::MeshBeaconVerify(BeaconState::Verify { dom, result: None }));
    }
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
        ProtoState::MeshBeaconSign(BeaconState::Sign { dom, signature }) => {
            if signature.is_some() {
                return fss.phase_error("write");
            }
            let dom = dom.clone();
            match sign_tbs(ctx, &dom, data) {
                Ok(sig) => {
                    *signature = Some(sig);
                    fss.phase = Phase::Proto(1);
                    RpcOutcome::Ok
                }
                Err(e) => fss.fail(ctx, &format!("mesh_beacon_sign: {e}")),
            }
        }
        ProtoState::MeshBeaconVerify(BeaconState::Verify { dom, result }) => {
            if result.is_some() {
                return fss.phase_error("write");
            }
            let dom = dom.clone();
            let verdict = verify_frame(ctx, &dom, data);
            *result = Some(verdict);
            fss.phase = Phase::Proto(1);
            RpcOutcome::Ok
        }
        _ => fss.phase_error("write"),
    }
}

fn sign_tbs<E: Env>(ctx: &mut CoreCtx<'_, E>, dom: &str, data: &[u8]) -> Result<[u8; 64], String> {
    let beacon = MeshBeacon::decode_tbs(data).map_err(|e| format!("TBS refused: {e}"))?;
    if beacon.encode_tbs().map_err(|e| format!("TBS refused: {e}"))? != data {
        return Err("TBS is not canonical".into());
    }
    let domain = Domain::from_name(dom);
    if beacon.domain_hash != domain.0 {
        return Err(format!("TBS is not for dom {dom}"));
    }
    let keys: Vec<Key> = ctx
        .ring
        .keys()
        .iter()
        .filter(|k| {
            k.proto == ProtoKind::MeshId
                && k.attr.find_val("dom") == Some(dom)
                && k.attr.find("disabled").is_none()
                && k.attr.find_val("role") != Some(PENDING_ROLE)
                && k.attr.find("cred").is_some()
        })
        .cloned()
        .collect();
    let mut candidates = Vec::new();
    for key in keys {
        let (_bytes, parsed) =
            meshkey::credential_for_key(ctx, &key).map_err(|e| format!("credential refused: {e}"))?;
        let leaf = parsed.leaf();
        if leaf.fields.reference.domain != domain {
            continue;
        }
        if leaf.fields.node_id().0 != beacon.node_id {
            continue;
        }
        if leaf.fields.reference.issuer_id.as_bytes() != &beacon.issuer_id {
            continue;
        }
        if leaf.fields.reference.serial.get() != beacon.serial {
            continue;
        }
        candidates.push((key, parsed));
    }
    if candidates.is_empty() {
        return Err(format!("no certified mesh_id matches the TBS for dom {dom}"));
    }
    if candidates.len() != 1 {
        return Err("ambiguous certified mesh_id matches the TBS".into());
    }
    let (key, parsed) = candidates.pop().expect("checked one candidate");
    let leaf = parsed.leaf();
    let Some(mut seed) = key.privattr.find_val("!sign").and_then(meshkey::key32) else {
        return Err("matching mesh_id has no !sign seed".into());
    };
    let seed = SeedGuard(std::mem::take(&mut seed));
    let derived = DalekEd25519.pubkey_from_seed(&seed.0);
    let Some(bound) = leaf.fields.beacon_signing_pub() else {
        return Err("credential has no beacon signing key".into());
    };
    if derived != *bound {
        return Err("stored !sign does not match the certificate beacon key".into());
    }
    if let Some(sign_attr) = key.attr.find_val("sign")
        && meshkey::key32(sign_attr) != Some(derived)
    {
        return Err("mesh_id sign= does not match the certificate beacon key".into());
    }
    if let Some(pub_attr) = key.attr.find_val("pub")
        && meshkey::key32(pub_attr) != Some(leaf.fields.static_x25519_pub)
    {
        return Err("mesh_id pub= does not match the credential static key".into());
    }
    if let Some(node_attr) = key.attr.find_val("node")
        && node_attr.parse::<NodeId>().map(|n| n.0).ok() != Some(beacon.node_id)
    {
        return Err("mesh_id node= does not match the TBS node ID".into());
    }
    let (pin, ca_epoch, view, state) =
        crlview::load_for(ctx, dom).map_err(|e| format!("trust refused: {e}"))?;
    let now = ctx.env.now_unix();
    let fresh = state.fresh(now).map_err(|e| format!("CRL refused: {e:?}"))?;
    let epoch = view.epoch(ca_epoch);
    let verified = parsed
        .verify(&pin, &leaf.fields.static_x25519_pub, epoch, &fresh)
        .map_err(|e| format!("credential refused: {e:?}"))?;
    let _ = verified;
    DalekEd25519
        .try_sign(&seed.0, BEACON_SIGN_LABEL, data)
        .ok_or_else(|| "signing failed".into())
}

fn verify_frame<E: Env>(ctx: &mut CoreCtx<'_, E>, dom: &str, frame: &[u8]) -> &'static str {
    let Ok(beacon) = MeshBeacon::decode_wire(frame) else {
        return "bad";
    };
    let domain = Domain::from_name(dom);
    if beacon.domain_hash != domain.0 {
        return "bad";
    }
    if beacon.encode_wire().map_or(true, |wire| wire != frame) {
        return "bad";
    }
    let Ok(parsed) = resolve_peer_credential(ctx, dom, &domain, &beacon) else {
        return "bad";
    };
    let leaf = parsed.leaf();
    if leaf.fields.reference.domain != domain
        || leaf.fields.node_id().0 != beacon.node_id
        || leaf.fields.reference.issuer_id.as_bytes() != &beacon.issuer_id
        || leaf.fields.reference.serial.get() != beacon.serial
    {
        return "bad";
    }
    let Some(pubkey) = leaf.fields.beacon_signing_pub() else {
        return "bad";
    };
    let tbs_len = frame.len() - BEACON_SIG_LEN;
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&frame[tbs_len..]);
    if !DalekEd25519.verify_strict_checked(
        pubkey,
        BEACON_SIGN_LABEL,
        &frame[..tbs_len],
        &signature,
    ) {
        return "bad";
    }
    let Ok((pin, ca_epoch, view, state)) = crlview::load_for(ctx, dom) else {
        return "bad";
    };
    let now = ctx.env.now_unix();
    let Ok(fresh) = state.fresh(now) else {
        return "bad";
    };
    let epoch = view.epoch(ca_epoch);
    match parsed.verify(&pin, &leaf.fields.static_x25519_pub, epoch, &fresh) {
        Ok(_) => "ok",
        Err(
            CredentialError::RevokedCertificate(_)
            | CredentialError::RevokedUser(..)
            | CredentialError::BelowEpochFloor,
        ) => "revoked",
        Err(_) => "bad",
    }
}

fn matches_beacon(parsed: &ParsedCredential, domain: Domain, beacon: &MeshBeacon) -> bool {
    let leaf = parsed.leaf();
    leaf.fields.reference.domain == domain
        && leaf.fields.node_id().0 == beacon.node_id
        && leaf.fields.reference.issuer_id.as_bytes() == &beacon.issuer_id
        && leaf.fields.reference.serial.get() == beacon.serial
}

fn resolve_peer_credential<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    domain: &Domain,
    beacon: &MeshBeacon,
) -> Result<ParsedCredential, String> {
    let keys: Vec<Key> = ctx
        .ring
        .keys()
        .iter()
        .filter(|k| {
            k.proto == ProtoKind::MeshPeer
                && k.attr.find_val("dom") == Some(dom)
                && k.attr.find("disabled").is_none()
                && (k.attr.find("cred").is_some() || k.attr.find("path").is_some())
        })
        .cloned()
        .collect();
    let mut chosen: Option<(Vec<u8>, ParsedCredential)> = None;
    let mut conflict = false;
    for key in keys {
        let Ok((bytes, parsed)) = meshkey::credential_for_key(ctx, &key) else {
            continue;
        };
        if let Some(node) = key.attr.find_val("node")
            && node.parse::<NodeId>().map(|n| n.0).ok() != Some(beacon.node_id)
        {
            continue;
        }
        if let Some(issuer) = key.attr.find_val("issuer")
            && issuer.parse::<IssuerId>().map(|i| *i.as_bytes()).ok()
                != Some(beacon.issuer_id)
        {
            continue;
        }
        if let Some(serial) = key.attr.find_val("serial")
            && serial.parse::<Serial>().map(|s| s.get()).ok() != Some(beacon.serial)
        {
            continue;
        }
        if !matches_beacon(&parsed, *domain, beacon) {
            continue;
        }
        match &chosen {
            Some((existing, _)) if existing != &bytes => conflict = true,
            Some(_) => {}
            None => chosen = Some((bytes, parsed)),
        }
    }
    if conflict {
        return Err("conflicting stored peer credentials".into());
    }
    if let Some((_, parsed)) = chosen {
        return Ok(parsed);
    }
    let path = format!("/n/dom/{dom}/peers/{}.cred", hex(&beacon.node_id));
    let raw = ctx
        .env
        .read_file(&path)
        .map_err(|e| format!("no stored credential for node: {e}"))?;
    let (_, parsed) = meshkey::credential_from_bytes(&raw)?;
    if !matches_beacon(&parsed, *domain, beacon) {
        return Err("stored credential does not match the beacon".into());
    }
    Ok(parsed)
}

/// Canonical `BeaconKeyPop` helper for a `mesh_id` key: signs the 148-byte
/// message under `r9 mesh beacon key pop\0`, requiring the key's public
/// `pub=`/`sign=` fields and stored `!sign` seed to match exactly.
pub fn sign_key_pop(key: &Key, pop: &BeaconKeyPop) -> Result<[u8; 64], String> {
    meshkey::sign_beacon_key_pop(key, pop)
}

fn copy_out(out: &mut [u8], bytes: &[u8]) -> RpcOutcome {
    if out.len() < bytes.len() {
        return RpcOutcome::Toosmall(bytes.len());
    }
    out[..bytes.len()].copy_from_slice(bytes);
    RpcOutcome::OkBytes(bytes.len())
}
