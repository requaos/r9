//! factotum's view of a domain's revocation list under the one policy in
//! `crypto::crl` (login step 9).
//!
//! A `mesh_crl dom= path=` key names a signed `revoked.roar`.  Every read is
//! verified against the `mesh_ca` key, refused if it rolls `crl_seq` or the
//! epoch back (`CrlFloor`; the accepted values are kept on the key as
//! `seq=` and `epoch=`, so an admin can also pin a floor), and judged by
//! `crypto::crl::freshness`.  A failed read keeps the last verified view.
//! An inline `mesh_crl serials= uids= floor=` key is a local list with no
//! signature or epoch: freshness is not enforced for it.

use std::collections::BTreeMap;

use crypto::cert::{InlineAuthorityDir, RoaringCrl, RoaringSet};
use crypto::crl::{CrlFloor, CrlStamp, Freshness, current_epoch, decode_crl, freshness};

use crate::env::Env;
use crate::proto::ProtoKind;
use crate::proto::noise_ik::find_key;
use crate::rpc::CoreCtx;

/// One domain's CRL as factotum last verified it.
#[derive(Clone, Debug, Default)]
pub struct CrlView {
    /// The revocations.
    pub crl: RoaringCrl,
    /// The signed file's stamp; `None` for an inline list or no key.
    pub stamp: Option<CrlStamp>,
    /// The highest `crl_seq` and epoch accepted.
    pub floor: CrlFloor,
    /// The verdict, for a signed CRL only.
    pub freshness: Option<Freshness>,
    /// Why the last read was refused, when the view is an older one.
    pub error: Option<String>,
}

impl CrlView {
    /// The epoch certificates are checked against.
    pub fn epoch(&self, configured_floor: u16) -> u16 {
        current_epoch(self.floor.epoch, configured_floor)
    }

    /// `Err` when a signed CRL is not fresh (owner Q5: no mesh dials or
    /// serving).  An inline list or no key is never refused here.
    pub fn require_fresh(&self) -> Result<(), String> {
        match self.freshness {
            Some(f) if !f.is_fresh() => Err(match &self.error {
                Some(e) => format!("{f} ({e})"),
                None => f.to_string(),
            }),
            _ => Ok(()),
        }
    }
}

/// The last verified signed view per domain.
pub type CrlViews = BTreeMap<String, CrlView>;

fn u_attr<T: std::str::FromStr + Default>(v: Option<&str>) -> T {
    v.and_then(|v| v.parse().ok()).unwrap_or_default()
}

/// Load `dom`'s CRL view.  A signed CRL that cannot be read, verified or is
/// a rollback is an error unless an earlier view of it verified.
pub fn load<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    ca_pub: &[u8; 32],
) -> Result<CrlView, String> {
    let Some(key) = find_key(ctx, ProtoKind::MeshCrl, dom, "") else {
        return Ok(CrlView::default());
    };
    let Some(path) = key.attr.find_val("path").map(str::to_string) else {
        return inline(&key.attr);
    };
    let now = ctx.env.now_unix();
    let cached = ctx.ring.crl_views.get(dom).cloned();
    let pinned = CrlFloor {
        seq: u_attr(key.attr.find_val("seq")),
        epoch: u_attr(key.attr.find_val("epoch")),
    };
    let mut floor = cached.as_ref().map_or(pinned, |v| v.floor);
    floor.seq = floor.seq.max(pinned.seq);
    floor.epoch = floor.epoch.max(pinned.epoch);
    match read_signed(ctx, &path, dom, ca_pub, floor, now) {
        Ok((crl, stamp, header)) => {
            floor.raise(&header);
            let view = CrlView {
                crl,
                stamp: Some(stamp),
                floor,
                freshness: Some(freshness(Some(&stamp), floor.epoch, now)),
                error: None,
            };
            ctx.ring.set_attr(key.id, "seq", &floor.seq.to_string());
            ctx.ring.set_attr(key.id, "epoch", &floor.epoch.to_string());
            ctx.ring.crl_views.insert(dom.to_string(), view.clone());
            Ok(view)
        }
        Err(e) => match cached {
            Some(mut view) => {
                view.freshness = Some(freshness(view.stamp.as_ref(), view.floor.epoch, now));
                view.error = Some(e);
                Ok(view)
            }
            None => Err(e),
        },
    }
}

fn read_signed<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    path: &str,
    dom: &str,
    ca_pub: &[u8; 32],
    floor: CrlFloor,
    now: u64,
) -> Result<(RoaringCrl, CrlStamp, crypto::cert::SignedCrlHeader), String> {
    let raw = ctx.env.read_file(path).map_err(|e| format!("CRL read failed ({path}): {e}"))?;
    // The pinned mesh_ca key signs; its kid is not checked here (as before).
    let kid = raw.get(6..8).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    let authority =
        InlineAuthorityDir { root_kid: kid, root_ed25519_pub: *ca_pub, delegated: None };
    let (crl, header) = decode_crl(&raw, dom, &authority, floor.epoch, floor.seq)
        .map_err(|e| format!("CRL header verification failed ({path}): {e:?}"))?;
    floor.admit(&header).map_err(|e| format!("{e} ({path})"))?;
    let published = ctx.env.file_mtime(path).unwrap_or(now);
    Ok((crl, CrlStamp::of(&header, published), header))
}

fn inline(attr: &crate::attr::AttrList) -> Result<CrlView, String> {
    let list = |field: &str| -> Result<Vec<u32>, String> {
        let Some(s) = attr.find_val(field) else {
            return Ok(Vec::new());
        };
        s.split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.parse::<u32>().map_err(|_| format!("invalid u32 in mesh_crl {field}={s}")))
            .collect()
    };
    let serials = list("serials")?;
    let uids = list("uids")?;
    let min_valid_epoch = match attr.find_val("floor") {
        Some(v) => v
            .trim()
            .parse::<u16>()
            .map_err(|_| format!("invalid u16 floor in mesh_crl floor={v}"))?,
        None => 0,
    };
    Ok(CrlView {
        crl: RoaringCrl {
            serials: RoaringSet::from_values(serials),
            uids: RoaringSet::from_values(uids),
            min_valid_epoch,
        },
        ..CrlView::default()
    })
}
