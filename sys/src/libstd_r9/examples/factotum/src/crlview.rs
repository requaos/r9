//! factotum's canonical view of a domain's signed `R9CRL\0\0\0` list under
//! the independently pinned `mesh_ca` root. A missing, stale, malformed,
//! rolled-back or wrongly signed list is refused fail-closed.

use std::collections::BTreeMap;

use crypto::crl::{CrlStamp, Freshness, current_epoch, freshness};
use crypto::identity::{CrlFields, CrlState, RootPin, VerifiedCrl};
use crypto::mac::blake3_hash;

use crate::env::Env;
use crate::proto::ProtoKind;
use crate::proto::noise_ik::find_key;
use crate::rpc::CoreCtx;

/// One domain's CRL as factotum last verified it.
#[derive(Clone, Debug)]
pub struct CrlView {
    /// Signed list fields.
    pub fields: CrlFields,
    /// BLAKE3 of the exact canonical `R9CRL\0\0\0` bytes.
    pub digest: [u8; 32],
    /// Trusted source publication time.
    pub published_unix: u64,
    /// The freshness verdict at the time of load.
    pub freshness: Freshness,
    /// Why the last read was refused, when an older view is retained.
    pub error: Option<String>,
}

impl Default for CrlView {
    fn default() -> Self {
        Self {
            fields: CrlFields { seq: 0, min_valid_epoch: 0, current_epoch: 0 },
            digest: [0; 32],
            published_unix: 0,
            freshness: Freshness::Stale(crypto::crl::Stale::NoCrl),
            error: Some("no verified domain CRL".to_string()),
        }
    }
}

impl CrlView {
    /// The epoch certificates are checked against: the published epoch,
    /// never below the configured `mesh_ca epoch=` floor.
    pub fn epoch(&self, configured_floor: u16) -> u16 {
        current_epoch(self.fields.current_epoch, configured_floor)
    }

    /// `Err` when the view is not fresh or carries a read error.
    pub fn require_fresh(&self) -> Result<(), String> {
        if let Some(e) = &self.error {
            return Err(format!("{} ({e})", self.freshness));
        }
        if !self.freshness.is_fresh() {
            return Err(self.freshness.to_string());
        }
        Ok(())
    }
}

/// The last verified signed view per domain.
pub type CrlViews = BTreeMap<String, CrlView>;

/// Load `dom`'s fresh canonical CRL view. Requires canonical `mesh_ca`
/// (`issuer=`, `kid=`, `pub=`) and a signed `mesh_crl path=` key.
pub fn load<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    ca_pub: &[u8; 32],
) -> Result<CrlView, String> {
    let (_, _, view, _) = load_with_pin(ctx, dom, Some(ca_pub))?;
    Ok(view)
}

pub(crate) fn load_for<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
) -> Result<(RootPin, u16, CrlView, CrlState), String> {
    load_with_pin(ctx, dom, None)
}

fn load_with_pin<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    expected_pub: Option<&[u8; 32]>,
    ) -> Result<(RootPin, u16, CrlView, CrlState), String> {
    let Some(ca) = find_key(ctx, ProtoKind::MeshCa, dom, "") else {
        return Err(format!("no mesh_ca key for dom {dom}"));
    };
    let (pin, ca_epoch) = crate::meshkey::root_pin_from_attrs(&ca.attr, dom)?;
    if let Some(pubkey) = expected_pub
        && pin.key.ed25519_pub != *pubkey
    {
        return Err("mesh_ca key does not match the pinned root".to_string());
    }
    let Some(key) = find_key(ctx, ProtoKind::MeshCrl, dom, "") else {
        return Err(format!("no mesh_crl key for dom {dom}"));
    };
    if key.attr.find_val("serials").is_some()
        || key.attr.find_val("uids").is_some()
        || key.attr.find_val("floor").is_some()
    {
        return Err("legacy inline mesh_crl list refused; a signed path= CRL is required".into());
    }
    let Some(path) = key.attr.find_val("path").map(str::to_string) else {
        return Err(format!("mesh_crl for dom {dom} has no path="));
    };
    let raw = ctx.env.read_file(&path).map_err(|e| format!("CRL read failed ({path}): {e}"))?;
    let now = ctx.env.now_unix();
    let published = ctx.env.file_mtime(&path).unwrap_or(now);
    let verified = VerifiedCrl::verify(&raw, &pin, published)
        .map_err(|e| format!("CRL verification failed ({path}): {e:?}"))?;
    let fields = verified.fields();
    let digest = blake3_hash_fn(&raw);
    let cached = ctx.ring.crl_views.get(dom).cloned();
    if let Some(old) = &cached {
        if fields.seq < old.fields.seq {
            return Err(format!(
                "CRL rollback refused ({path}): seq {} is below accepted seq {}",
                fields.seq, old.fields.seq
            ));
        }
        if fields.seq == old.fields.seq && digest != old.digest {
            return Err(format!(
                "CRL refused ({path}): seq {} was already accepted with another body",
                fields.seq
            ));
        }
        if fields.min_valid_epoch < old.fields.min_valid_epoch {
            return Err(format!(
                "CRL floor rollback refused ({path}): {} is below {}",
                fields.min_valid_epoch, old.fields.min_valid_epoch
            ));
        }
    }
    let newest = cached
        .as_ref()
        .map_or(fields.current_epoch, |old| old.fields.current_epoch.max(fields.current_epoch));
    let stamp = CrlStamp { seq: fields.seq, epoch: fields.current_epoch, published_unix: published };
    let verdict = freshness(Some(&stamp), newest, now);
    if !verdict.is_fresh() {
        return Err(verdict.to_string());
    }
    let view = CrlView {
        fields,
        digest,
        published_unix: published,
        freshness: verdict,
        error: None,
    };
    ctx.ring.crl_views.insert(dom.to_string(), view.clone());
    ctx.ring.set_attr(key.id, "seq", &fields.seq.to_string());
    ctx.ring.set_attr(key.id, "epoch", &fields.current_epoch.to_string());
    let state = CrlState::restore(verified);
    Ok((pin, ca_epoch, view, state))
}

fn blake3_hash_fn(bytes: &[u8]) -> [u8; 32] {
    blake3_hash(bytes)
}
