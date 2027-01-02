//! `factotum` authentication protocols and mesh RPCs.

pub mod mesh_beacon;
pub mod migration;
pub mod noise_ik;
pub mod p9any;
pub mod p9sk1;
pub mod pass;

use r9_cmdlib::quote;

use crate::attr::{AttrKind, AttrList};
use crate::des::{self, DES_KEY_LEN};
use crate::env::Env;
use crate::keyring::{KeyId, KeyRing};
use crate::rpc::{CoreCtx, FsState, RpcOutcome};

/// Shared donor error strings (`factotum/fs.c:20-24`).
pub const E_ASPROTO: &str = "auth server protocol botch";
pub const E_BADARG: &str = "invalid argument";
pub const E_BADKEY: &str = "bad key";
pub const E_NEGOTIATION: &str = "negotiation failed, no common protocols or keys";
pub const E_TOOLARGE: &str = "rpc too large";

/// Supported protocols in `prototab[]` alphabetical order (`fs.c:26-45`).
pub const ALL_PROTOS: &[ProtoKind] = &[ProtoKind::P9Any, ProtoKind::P9Sk1, ProtoKind::Pass];

/// Protocols advertised and negotiated by `p9any` (`p9any.c:15-17`).
pub const NEGOTIABLE_PROTOS: &[ProtoKind] = &[ProtoKind::P9Sk1];

/// The refusal for a legacy ticket protocol started without `factotum -L`.
pub fn legacy_refusal(proto: ProtoKind) -> String {
    format!("proto {} is the legacy ticket line; start factotum with -L", proto.name())
}

/// The refusal for a ticket-line use of a domain the mesh authority owns.
pub fn mesh_dom_refusal(dom: &str) -> String {
    format!("dom {} is a mesh domain; the p9sk1 ticket line cannot serve it", quote(dom))
}

/// The protocols `/mnt/factotum/proto` lists: the ticket line only under `-L`.
pub fn listed_protos(legacy: bool) -> impl Iterator<Item = ProtoKind> {
    ALL_PROTOS.iter().copied().filter(move |p| legacy || !p.is_legacy())
}

/// Protocol identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProtoKind {
    P9Any,
    P9Sk1,
    Pass,
    NoiseIk,
    MeshCa,
    MeshId,
    MeshPeer,
    MeshCrl,
    MeshUsers,
    MeshBeaconSign,
    MeshBeaconVerify,
}

impl ProtoKind {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "p9any" => Some(Self::P9Any),
            "p9sk1" => Some(Self::P9Sk1),
            "pass" => Some(Self::Pass),
            "noise_ik" => Some(Self::NoiseIk),
            "mesh_ca" => Some(Self::MeshCa),
            "mesh_id" => Some(Self::MeshId),
            "mesh_peer" => Some(Self::MeshPeer),
            "mesh_crl" => Some(Self::MeshCrl),
            "mesh_users" => Some(Self::MeshUsers),
            "mesh_beacon_sign" => Some(Self::MeshBeaconSign),
            "mesh_beacon_verify" => Some(Self::MeshBeaconVerify),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::P9Any => "p9any",
            Self::P9Sk1 => "p9sk1",
            Self::Pass => "pass",
            Self::NoiseIk => "noise_ik",
            Self::MeshCa => "mesh_ca",
            Self::MeshId => "mesh_id",
            Self::MeshPeer => "mesh_peer",
            Self::MeshCrl => "mesh_crl",
            Self::MeshUsers => "mesh_users",
            Self::MeshBeaconSign => "mesh_beacon_sign",
            Self::MeshBeaconVerify => "mesh_beacon_verify",
        }
    }

    /// The p9sk1 ticket line (`p9any` negotiates only `p9sk1`), fenced behind
    /// `factotum -L`: the mesh domain authority is r9's only identity root.
    pub fn is_legacy(self) -> bool {
        matches!(self, Self::P9Any | Self::P9Sk1)
    }

    /// The mesh domain authority's key types; their `dom=` names a mesh domain.
    pub fn is_mesh_key(self) -> bool {
        matches!(
            self,
            Self::MeshCa | Self::MeshId | Self::MeshPeer | Self::MeshCrl | Self::MeshUsers
        )
    }

    pub fn key_prompt(self) -> &'static str {
        match self {
            Self::P9Any => "",
            Self::P9Sk1 => "user? !password?",
            Self::Pass => "user? !password?",
            Self::NoiseIk
            | Self::MeshCa
            | Self::MeshId
            | Self::MeshPeer
            | Self::MeshCrl
            | Self::MeshUsers
            | Self::MeshBeaconSign
            | Self::MeshBeaconVerify => "",
        }
    }

    pub fn takes_keys(self) -> bool {
        matches!(
            self,
            Self::P9Sk1
                | Self::Pass
                | Self::MeshCa
                | Self::MeshId
                | Self::MeshPeer
                | Self::MeshCrl
                | Self::MeshUsers
        )
    }

    /// Protocol-specific `addkey` (`rpc.c:496`, `p9sk1.c:385`, `pass.c:97`).
    pub fn add_key(
        self,
        ring: &mut KeyRing,
        attr: AttrList,
        privattr: AttrList,
        before: bool,
    ) -> Result<KeyId, String> {
        // A domain belongs to one authority: a p9sk1 key may not name a mesh
        // domain, and a mesh key may not name a ticket domain.
        if let Some(dom) = attr.find_val("dom") {
            if self == Self::P9Sk1 && ring.is_mesh_dom(dom) {
                return Err(mesh_dom_refusal(dom));
            }
            if self.is_mesh_key() && ring.is_ticket_dom(dom) {
                return Err(format!(
                    "dom {} carries legacy p9sk1 keys; delete them before adding {} keys",
                    quote(dom),
                    self.name()
                ));
            }
        }
        match self {
            Self::P9Any => Err(format!("proto {} doesn't take keys", self.name())),
            Self::Pass => Ok(ring.replace_key(self, attr, privattr, None, before)),
            Self::NoiseIk | Self::MeshBeaconSign | Self::MeshBeaconVerify => {
                Err(format!("proto {} doesn't take keys", self.name()))
            }
            Self::MeshCa | Self::MeshId | Self::MeshPeer | Self::MeshCrl | Self::MeshUsers => {
                Ok(ring.replace_key(self, attr, privattr, None, before))
            }
            Self::P9Sk1 => {
                let des_key = if let Some(hex) = privattr.find_val("!hex") {
                    parse_hex_key7(hex).ok_or_else(|| "malformed key data".to_string())?
                } else if let Some(pw) = privattr.find_val("!password") {
                    des::passtokey(pw.as_bytes())
                } else {
                    return Err("no key data".to_string());
                };
                Ok(ring.replace_key(self, attr, privattr, Some(des_key), before))
            }
        }
    }
}

/// Active protocol instance inside an [`FsState`].
#[derive(Debug)]
pub enum ProtoState {
    Pass(pass::PassState),
    P9Sk1(p9sk1::P9Sk1State),
    P9Any(p9any::P9AnyState),
    MeshBeaconSign(mesh_beacon::BeaconState),
    MeshBeaconVerify(mesh_beacon::BeaconState),
}

impl ProtoState {
    pub fn phase_name(&self, phase: u8) -> Option<&'static str> {
        match self {
            Self::Pass(_) => pass::phase_name(phase),
            Self::P9Sk1(_) => p9sk1::phase_name(phase),
            Self::P9Any(_) => p9any::phase_name(phase),
            Self::MeshBeaconSign(_) => mesh_beacon::phase_name(phase),
            Self::MeshBeaconVerify(_) => mesh_beacon::phase_name(phase),
        }
    }
}

/// Parse `role=` attribute (`factotum/util.c:505-517`):
/// `Ok(true)` for `"client"`, `Ok(false)` for `"server"`.
pub fn is_client(role: Option<&str>) -> Result<bool, String> {
    match role {
        None => Err("role not specified".to_string()),
        Some("server") => Ok(false),
        Some("client") => Ok(true),
        Some(other) => Err(format!("unknown role {}", quote(other))),
    }
}

/// Build an attribute list with `proto=<name>` prepended (used by `ctlwrite`).
pub fn with_proto_prefix(proto_name: &str, rest: &AttrList) -> AttrList {
    let mut out = AttrList::new();
    out.push(AttrKind::Nameval, "proto", proto_name);
    out.0.extend(rest.0.iter().cloned());
    out
}

fn parse_hex_key7(hex: &str) -> Option<[u8; DES_KEY_LEN]> {
    let bytes = hex.as_bytes();
    if bytes.len() != 2 * DES_KEY_LEN {
        return None;
    }
    let mut out = [0u8; DES_KEY_LEN];
    for i in 0..DES_KEY_LEN {
        let hi = unhex(bytes[2 * i])?;
        let lo = unhex(bytes[2 * i + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn unhex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Dispatch protocol `init`.
pub fn proto_init<E: Env>(
    proto: ProtoKind,
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
) -> RpcOutcome {
    match proto {
        ProtoKind::Pass => pass::init(fss, ctx),
        ProtoKind::P9Sk1 => p9sk1::init(fss, ctx),
        ProtoKind::P9Any => p9any::init(fss, ctx),
        ProtoKind::NoiseIk => {
            fss.fail(ctx, "noise_ik: start requires role=client|server profile=<name>")
        }
        ProtoKind::MeshBeaconSign | ProtoKind::MeshBeaconVerify => {
            mesh_beacon::init(fss, ctx)
        }
        ProtoKind::MeshCa
        | ProtoKind::MeshId
        | ProtoKind::MeshPeer
        | ProtoKind::MeshCrl
        | ProtoKind::MeshUsers => {
            fss.fail(ctx, "mesh key types are not protocol instances")
        }
    }
}

/// Dispatch protocol `read`.
pub fn proto_read<E: Env>(
    fss: &mut FsState,
    ctx: &mut CoreCtx<'_, E>,
    out: &mut [u8],
) -> RpcOutcome {
    match fss.proto {
        Some(ProtoKind::Pass) => pass::read(fss, out),
        Some(ProtoKind::P9Sk1) => p9sk1::read(fss, out),
        Some(ProtoKind::P9Any) => p9any::read(fss, ctx, out),
        Some(ProtoKind::NoiseIk) => fss.fail(ctx, "noise_ik: no fixed-message state"),
        Some(ProtoKind::MeshBeaconSign) | Some(ProtoKind::MeshBeaconVerify) => {
            mesh_beacon::read(fss, ctx, out)
        }
        _ => fss.fail(ctx, "no current protocol"),
    }
}

/// Dispatch protocol `write`.
pub fn proto_write<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, data: &[u8]) -> RpcOutcome {
    match fss.proto {
        Some(ProtoKind::Pass) => pass::write(fss),
        Some(ProtoKind::P9Sk1) => p9sk1::write(fss, ctx, data),
        Some(ProtoKind::P9Any) => p9any::write(fss, ctx, data),
        Some(ProtoKind::NoiseIk) => fss.fail(ctx, "noise_ik: no fixed-message state"),
        Some(ProtoKind::MeshBeaconSign) | Some(ProtoKind::MeshBeaconVerify) => {
            mesh_beacon::write(fss, ctx, data)
        }
        _ => fss.fail(ctx, "no current protocol"),
    }
}
