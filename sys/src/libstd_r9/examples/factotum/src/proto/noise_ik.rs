//! `proto=noise_ik` — the domain-authenticated Noise_IKpsk2 exchange over
//! factotum's RPC (see `docs/factotum-mesh-bringup.md` §§8–11
//! and `docs/meshcerts_roaringbitmap_crl_integration.md` §3).
//!
//! The client's `read` yields `write <296-byte Msg1>`, its `write` takes
//! `write <112-byte Msg2>`, and the final `read` yields
//! `done <session[32]><cap_token[32]><peer_node_id[16]>`.  The server is the
//! mirror: `write <Msg1>`, `read -> write <Msg2>`, `read -> done ...`, and its
//! `done` also carries the grant it signed: `<principal_uid u32><leaf_serial
//! u32><parent_serial u32><parent_uid u32><groups u64><epoch u16><cert_flags
//! u8>`, little-endian, after the same 80 bytes: the flags say whether the
//! caller's certificate carries a user principal (`USER`) or is a node's.
//! The `attr` rpc then names the same grant: `peeruid= peerserial=
//! peermask=0x.. peerflags= peerepoch=` (with `peerissuer=` for a delegated
//! certificate, and `peeruser=`/`peergroups=` for a user certificate).
//!
//! Keys are held in the ordinary key ring under the mesh types: `mesh_ca`
//! (`pub`, `epoch`), `mesh_id` (`!priv`, optional `cert`), `mesh_peer`
//! (`rs`, optional `!psk`) and `mesh_crl` (`path` or inline `serials`/`uids`).
//! A `mesh_id` a delegated authority certified also keeps that authority as
//! `subca=<cert hex> subca_pub=<ed25519 hex>`: the client presents it in
//! Message 1's chain block and the server verifies the chain up to the
//! `mesh_ca` (whose `kid=` it then needs), its parent's serial and uid
//! riding in `done`.
//! Because the ring's `ctl` formatter masks every `!` field, `/ctl` never
//! echoes the private seed or the PSK.
//!
//! A server peer holding a user certificate (`USER`, uid not 0 or
//! `ANON_UID`) leaves AuthInfo behind: `cuid = suid =` its name in the signed
//! directory (`mesh_users dom= path= [sig=] [seq=]`) or its decimal uid, and
//! `secret` = the session secret, so the `authinfo` rpc mints the
//! `#¤/caphash` capability `auth_chuid` needs.  `role=server need=user` is
//! the interactive-login check: it refuses a peer whose certificate is not a
//! user certificate, and a user missing from the directory.

use crypto::cert::{
    CertFlags, CrlChecker, DalekEd25519, MeshCert, PresentedAuthority, RoaringCrl,
    VerifiedChainOutcome, hash_auth_domain,
};
use crypto::userdir::{
    ANON_UID, NODE_UID, UserDirectory, interactive_name, principal_name, verify_signed,
};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, CapGrant, ClientAuthPayload, HandshakeOutcome, InitiatorHandshake,
    MSG1_LEN, MSG1_MAX_LEN, MSG2_LEN, ResponderHandshake, X25519, msg1_len,
};

use r9_cmdlib::quote;

use crate::attr::{AttrKind, AttrList};
use crate::env::Env;
use crate::keyring::{FindKeyResult, Key, KeyQuery, zeroize_bytes};
use crate::proto::{ProtoKind, ProtoState, is_client};
use crate::rpc::{CoreCtx, FsState, Phase, RpcOutcome};
use crate::wire::AuthInfo;

const PROLOGUE: &[u8] = b"9P2000.aead/factotum";
const DONE_LEN: usize = 32 + 32 + 16;
/// The server's `done`: the grant it signed after the client's 80 bytes.
pub const SERVER_DONE_LEN: usize = DONE_LEN + 4 * 4 + 8 + 2 + 1;

/// Whether a verified certificate names a user principal: the `USER` role
/// and a uid that is neither the NODE-only 0 nor the anonymous principal.
pub fn is_user_cert(cert: &MeshCert) -> bool {
    cert.cert_flags & CertFlags::USER != 0
        && cert.principal_uid() != NODE_UID
        && cert.principal_uid() != ANON_UID
}

/// One running `noise_ik` exchange.
pub struct NoiseState {
    client: bool,
    step: u8,
    need_user: bool,
    /// `login=console`: a local console login's loopback (owner Q5).
    console: bool,
    msg1: Vec<u8>,
    msg2: Vec<u8>,
    done: Vec<u8>,
    initiator: Option<InitiatorHandshake>,
    responder: Option<ResponderHandshake>,
}

impl NoiseState {
    /// A stable phase word for the RPC's phase errors.
    pub fn phase_name(&self, _phase: u8) -> Option<&'static str> {
        Some("noise_ik")
    }
}

impl Drop for NoiseState {
    fn drop(&mut self) {
        zeroize_bytes(&mut self.msg1);
        zeroize_bytes(&mut self.msg2);
        zeroize_bytes(&mut self.done);
    }
}

impl core::fmt::Debug for NoiseState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NoiseState")
            .field("client", &self.client)
            .field("step", &self.step)
            .field("need_user", &self.need_user)
            .field("console", &self.console)
            .finish_non_exhaustive()
    }
}

pub(crate) fn find_key<E: Env>(
    ctx: &CoreCtx<'_, E>,
    proto: ProtoKind,
    dom: &str,
    extra: &str,
) -> Option<Key> {
    let mut mut_line = format!("proto={} dom={}", proto.name(), quote(dom));
    if !extra.is_empty() {
        mut_line.push(' ');
        mut_line.push_str(extra);
    }
    let pat = AttrList::parse(&mut_line);
    let empty = AttrList::new();
    match ctx.ring.find_key(
        ctx.owner,
        false,
        &KeyQuery {
            sysuser: None,
            attr0: &pat,
            attr1: &empty,
            noconf: false,
            skip: 0,
            usedisabled: false,
        },
    ) {
        FindKeyResult::Found(key) => Some(key),
        _ => None,
    }
}

pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
    }
    Some(out)
}

pub(crate) fn hex32(s: Option<&str>) -> Option<[u8; 32]> {
    unhex(s?)?.try_into().ok()
}

/// The delegated authority a `mesh_id` keeps (`subca=`, `subca_pub=`).
pub(crate) fn key_chain(attr: &AttrList) -> Result<Vec<PresentedAuthority>, String> {
    match (attr.find_val("subca"), attr.find_val("subca_pub")) {
        (None, None) => Ok(Vec::new()),
        (Some(c), Some(p)) => {
            let cert = unhex(c)
                .filter(|b| b.len() == crypto::cert::MESH_CERT_LEN)
                .and_then(|b| MeshCert::from_bytes(&b).ok())
                .ok_or("subca is not a certificate")?;
            let sign_pub = hex32(Some(p)).ok_or("subca_pub is not 32 hex bytes")?;
            Ok(vec![(cert, sign_pub)])
        }
        _ => Err("subca and subca_pub go together".to_string()),
    }
}

/// The one certificate check factotum makes (the peer's in `noise_ik`,
/// its own at install and unlock): the leaf and every presented authority
/// up to the domain's `mesh_ca`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn verify_cert<R: CrlChecker>(
    cert: &MeshCert,
    chain: &[PresentedAuthority],
    crl: &R,
    dom: &str,
    ca_kid: Option<u16>,
    ca_pub: &[u8; 32],
    role: u8,
    epoch: u16,
    x25519_pub: Option<&[u8; 32]>,
) -> Result<VerifiedChainOutcome, String> {
    cert.verify_presented(
        &DalekEd25519,
        crl,
        ca_kid,
        ca_pub,
        chain,
        &hash_auth_domain(dom),
        role,
        epoch,
        x25519_pub,
    )
    .map_err(|e| format!("{e:?}"))
}

pub(crate) fn kid_attr(key: &Key) -> Option<u16> {
    key.attr.find_val("kid").and_then(|v| v.parse::<u16>().ok())
}

fn u16_attr(key: &Key, name: &str) -> u16 {
    key.attr.find_val(name).and_then(|v| v.parse::<u16>().ok()).unwrap_or(0)
}

fn random32<E: Env>(env: &mut E) -> [u8; 32] {
    let mut out = [0u8; 32];
    env.fill_random(&mut out);
    out
}

fn random8<E: Env>(env: &mut E) -> [u8; 8] {
    let mut out = [0u8; 8];
    env.fill_random(&mut out);
    out
}

/// The one domain the ring's enabled `mesh_id` keys name, for a `start`
/// with no `dom` (a kernel `MAEAD` mount without `-k dom=`).
fn sole_mesh_id_dom<E: Env>(ctx: &CoreCtx<'_, E>) -> Option<String> {
    let mut doms = ctx
        .ring
        .keys()
        .iter()
        .filter(|k| k.proto == ProtoKind::MeshId && k.attr.find_val("disabled").is_none())
        .filter_map(|k| k.attr.find_val("dom"));
    let first = doms.next()?;
    doms.all(|dom| dom == first).then(|| first.to_string())
}

/// Owner Q5 at `start`: with a signed CRL configured for `dom`, a dial or a
/// serve needs a fresh one (a console login's loopback excepted), and the
/// `mesh_id` it will use must not be revoked or expired at the published
/// epoch.
fn dial_check<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    console: bool,
    own: &Key,
    client: bool,
) -> Result<(), String> {
    let refused = if client { "mesh dials refused" } else { "mesh serving refused" };
    let Some(ca) = find_key(ctx, ProtoKind::MeshCa, dom, "") else {
        return Ok(());
    };
    let Some(ca_pub) = hex32(ca.attr.find_val("pub")) else {
        return Ok(());
    };
    let view = match crate::crlview::load(ctx, dom, &ca_pub) {
        Ok(view) => view,
        // The server half reports an unreadable CRL when Message 1 arrives.
        Err(_) if console => return Ok(()),
        Err(e) => return Err(format!("{e}; {refused}")),
    };
    if !console {
        view.require_fresh().map_err(|e| format!("{e}; {refused}"))?;
    }
    let Some(cert) = own.attr.find_val("cert").and_then(unhex) else {
        return Ok(());
    };
    let Ok(cert) = MeshCert::from_bytes(&cert) else {
        return Ok(());
    };
    let epoch = view.epoch(u16_attr(&ca, "epoch"));
    crypto::crl::recheck(&cert, &view.crl, epoch)
        .map_err(|e| format!("own certificate refused: {e:?}"))?;
    for (issuer, _) in key_chain(&own.attr)? {
        crypto::crl::recheck(&issuer, &view.crl, epoch)
            .map_err(|e| format!("own issuer refused: {e:?}"))?;
    }
    Ok(())
}

/// Start a `noise_ik` client or server.
pub fn init<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>) -> RpcOutcome {
    let attr = fss.attr.clone();
    let Some(dom) = attr.find_val("dom").map(str::to_string).or_else(|| sole_mesh_id_dom(ctx)) else {
        return fss.fail(ctx, "noise_ik: dom not specified");
    };
    let client = match is_client(attr.find_val("role")) {
        Ok(client) => client,
        Err(e) => return fss.fail(ctx, &format!("noise_ik: {e}")),
    };
    let node = attr.find_val("node").unwrap_or("").to_string();
    let need_user = match attr.find_val("need") {
        None => false,
        Some("user") if !client => true,
        Some(other) => {
            return fss.fail(ctx, &format!("noise_ik: need={} is not a server need", quote(other)));
        }
    };

    let console = match attr.find_val("login") {
        None => false,
        Some("console") => true,
        Some(other) => {
            return fss.fail(ctx, &format!("noise_ik: login={} is not console", quote(other)));
        }
    };
    let role_name = if client { "role=client" } else { "role=server" };
    // A client start (a kernel MAEAD mount) is the logged-in user's when
    // login loaded one (`user=`), never the machine's beside it.
    let user_id = client.then(|| find_key(ctx, ProtoKind::MeshId, &dom, "role=client user?"));
    let Some(id) = user_id.flatten().or_else(|| find_key(ctx, ProtoKind::MeshId, &dom, role_name))
    else {
        return fss.fail(ctx, &format!("noise_ik: no mesh_id key for dom {dom} ({role_name})"));
    };
    if let Err(e) = dial_check(ctx, &dom, console, &id, client) {
        return fss.fail(ctx, &format!("noise_ik: {e}"));
    }
    let Some(mut local_static) = hex32(id.privattr.find_val("!priv")) else {
        return fss.fail(ctx, "noise_ik: mesh_id has no valid !priv");
    };
    let epoch = u16_attr(&id, "epoch");
    let mut ephemeral = random32(ctx.env);

    if client {
        let node_query = format!("node={}", quote(&node));
        let Some(peer) = find_key(ctx, ProtoKind::MeshPeer, &dom, &node_query) else {
            zeroize_bytes(&mut local_static);
            zeroize_bytes(&mut ephemeral);
            return fss.fail(ctx, &format!("noise_ik: no mesh_peer key for node {node}"));
        };
        let Some(rs) = hex32(peer.attr.find_val("rs")) else {
            zeroize_bytes(&mut local_static);
            zeroize_bytes(&mut ephemeral);
            return fss.fail(ctx, "noise_ik: mesh_peer has no valid rs");
        };
        let mut psk =
            peer.privattr.find_val("!psk").and_then(|v| hex32(Some(v))).unwrap_or([0u8; 32]);
        let cert = match id.attr.find_val("cert") {
            Some(hex) => match unhex(hex).and_then(|b| MeshCert::from_bytes(&b).ok()) {
                Some(cert) => cert,
                None => {
                    zeroize_bytes(&mut local_static);
                    zeroize_bytes(&mut ephemeral);
                    zeroize_bytes(&mut psk);
                    return fss.fail(ctx, "noise_ik: mesh_id cert is malformed");
                }
            },
            None => MeshCert::empty(),
        };
        let chain = match key_chain(&id.attr) {
            Ok(chain) => chain,
            Err(e) => {
                zeroize_bytes(&mut local_static);
                zeroize_bytes(&mut ephemeral);
                zeroize_bytes(&mut psk);
                return fss.fail(ctx, &format!("noise_ik: mesh_id {e}"));
            }
        };
        let payload = ClientAuthPayload {
            auth_flags: if cert.is_empty() { 0 } else { AUTH_FLAG_HAS_CERT },
            reserved: [0; 3],
            client_epoch_le: epoch.to_le_bytes(),
            mount_flags_le: 0u16.to_le_bytes(),
            nonce_salt: random8(ctx.env),
            cert,
        };
        let mut initiator =
            InitiatorHandshake::new(&X25519, PROLOGUE, local_static, ephemeral, rs, psk);
        zeroize_bytes(&mut local_static);
        zeroize_bytes(&mut ephemeral);
        zeroize_bytes(&mut psk);
        let mut msg1 = vec![0u8; msg1_len(chain.len())];
        if initiator.write_msg1_chained(&X25519, &payload, &chain, &mut msg1).is_err() {
            return fss.fail(ctx, "noise_ik: Message 1 could not be written");
        }
        fss.ps = Some(ProtoState::NoiseIk(NoiseState {
            client: true,
            step: 0,
            need_user: false,
            console,
            msg1,
            msg2: Vec::new(),
            done: Vec::new(),
            initiator: Some(initiator),
            responder: None,
        }));
        fss.phase = Phase::Proto(0);
        return RpcOutcome::Ok;
    }

    let mut psk = find_key(ctx, ProtoKind::MeshPeer, &dom, "")
        .and_then(|k| k.privattr.find_val("!psk").and_then(|v| hex32(Some(v))))
        .unwrap_or([0u8; 32]);
    let responder = ResponderHandshake::new(&X25519, PROLOGUE, local_static, ephemeral, psk);
    zeroize_bytes(&mut local_static);
    zeroize_bytes(&mut ephemeral);
    zeroize_bytes(&mut psk);
    fss.ps = Some(ProtoState::NoiseIk(NoiseState {
        client: false,
        step: 0,
        need_user,
        console,
        msg1: Vec::new(),
        msg2: Vec::new(),
        done: Vec::new(),
        initiator: None,
        responder: Some(responder),
    }));
    fss.phase = Phase::Proto(0);
    RpcOutcome::Ok
}

/// `read`: yield the next `write <msg>` or the final `done <outcome>`.
pub fn read<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, out: &mut [u8]) -> RpcOutcome {
    let Some(ProtoState::NoiseIk(state)) = fss.ps.as_mut() else {
        return fss.fail(ctx, "noise_ik: no state");
    };
    match (state.client, state.step) {
        (true, 0) => {
            let need = 6 + state.msg1.len();
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let mut msg = Vec::with_capacity(need);
            msg.extend_from_slice(b"write ");
            msg.extend_from_slice(&state.msg1);
            state.step = 1;
            copy_out(fss, out, &msg)
        }
        (false, 1) => {
            let need = 6 + state.msg2.len();
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let mut msg = Vec::with_capacity(need);
            msg.extend_from_slice(b"write ");
            msg.extend_from_slice(&state.msg2);
            state.step = 2;
            copy_out(fss, out, &msg)
        }
        (_, 2) if !state.done.is_empty() => {
            let need = 5 + state.done.len();
            if out.len() < need {
                return RpcOutcome::Toosmall(need);
            }
            let mut msg = Vec::with_capacity(need);
            msg.extend_from_slice(b"done ");
            msg.extend_from_slice(&state.done);
            state.step = 3;
            fss.phase = Phase::Established;
            let res = copy_out(fss, out, &msg);
            zeroize_bytes(&mut msg);
            res
        }
        _ => fss.phase_error("read"),
    }
}

/// `write`: take the peer's Message 1 or Message 2.
pub fn write<E: Env>(fss: &mut FsState, ctx: &mut CoreCtx<'_, E>, data: &[u8]) -> RpcOutcome {
    let Some(ProtoState::NoiseIk(state)) = fss.ps.as_mut() else {
        return fss.fail(ctx, "noise_ik: no state");
    };
    if state.client {
        if state.step != 1 || data.len() != MSG2_LEN {
            return fss.phase_error("write");
        }
        let Some(initiator) = state.initiator.take() else {
            return fss.fail(ctx, "noise_ik: no initiator state");
        };
        let Ok(msg2): Result<[u8; MSG2_LEN], _> = data.try_into() else {
            return fss.phase_error("write");
        };
        let outcome = match initiator.read_msg2(&X25519, &msg2) {
            Ok(outcome) => outcome,
            Err(e) => return fss.fail(ctx, &format!("noise_ik: Message 2 refused: {e:?}")),
        };
        state.done = done_bytes(&outcome);
        state.step = 2;
        fss.phase = Phase::Proto(0);
        return RpcOutcome::Ok;
    }

    if state.step != 0 || !(MSG1_LEN..=MSG1_MAX_LEN).contains(&data.len()) {
        return fss.phase_error("write");
    }
    let Some(mut responder) = state.responder.take() else {
        return fss.fail(ctx, "noise_ik: no responder state");
    };
    let (peer_static, auth, chain) = match responder.read_msg1_chained(&X25519, data) {
        Ok(read) => read,
        Err(e) => return fss.fail(ctx, &format!("noise_ik: Message 1 refused: {e:?}")),
    };
    let Some(dom) = fss.attr.find_val("dom").map(str::to_string) else {
        return fss.fail(ctx, "noise_ik: dom disappeared");
    };
    let Some(ca) = find_key(ctx, ProtoKind::MeshCa, &dom, "") else {
        return fss.fail(ctx, &format!("noise_ik: no mesh_ca key for dom {dom}"));
    };
    let Some(ca_pub) = hex32(ca.attr.find_val("pub")) else {
        return fss.fail(ctx, "noise_ik: mesh_ca has no valid pub");
    };
    if !auth.has_cert() {
        return fss.fail(ctx, "noise_ik: peer presented no certificate");
    }
    let console = state.console;
    let view = match crate::crlview::load(ctx, &dom, &ca_pub) {
        Ok(view) => view,
        // A console login with an unreadable CRL, like a terminal's (Q5).
        Err(_) if console => crate::crlview::CrlView::default(),
        Err(e) => return fss.fail(ctx, &format!("noise_ik: {e}")),
    };
    // Owner Q5: a stale CRL refuses mesh serving, except the loopback of a
    // local console login (the server's own `login=console`).
    if let Err(e) = view.require_fresh()
        && !state.console
    {
        return fss.fail(ctx, &format!("noise_ik: {e}; mesh serving refused"));
    }
    let epoch = view.epoch(u16_attr(&ca, "epoch"));
    let verified = match verify_cert(
        &auth.cert,
        chain.as_slice(),
        &view.crl,
        &dom,
        kid_attr(&ca),
        &ca_pub,
        CertFlags::NODE,
        epoch,
        Some(&peer_static),
    ) {
        Ok(verified) => verified,
        Err(e) => return fss.fail(ctx, &format!("noise_ik: peer certificate refused: {e}")),
    };
    let principal = verified.principal_uid;
    let serial = verified.leaf_serial;
    let groups = auth.cert.groups_mask();
    let cert_flags = auth.cert.cert_flags;
    let user = is_user_cert(&auth.cert);
    if state.need_user && !user {
        return fss.fail(
            ctx,
            &format!("noise_ik: need=user refuses a node certificate (uid {principal})"),
        );
    }
    let login = if user {
        let dir = match load_users(ctx, &dom, kid_attr(&ca), &ca_pub) {
            Ok(dir) => dir,
            Err(e) => return fss.fail(ctx, &format!("noise_ik: {e}")),
        };
        // Owner Q1: an interactive login needs a directory row; other mesh
        // access falls back to the decimal uid.
        let name = if state.need_user {
            match interactive_name(dir.as_ref(), principal) {
                Some(name) => name,
                None => {
                    return fss.fail(
                        ctx,
                        &format!("noise_ik: need=user: uid {principal} has no directory entry"),
                    );
                }
            }
        } else {
            principal_name(dir.as_ref(), principal)
        };
        Some((name, dir.map(|d| d.group_names(groups).join(",")).unwrap_or_default()))
    } else {
        None
    };
    let mut token = cap_token(ctx.env, principal, serial, epoch);
    let grant = CapGrant {
        cap_token: token,
        principal_uid_le: principal.to_le_bytes(),
        cert_serial_le: serial.to_le_bytes(),
        groups_mask_le: groups.to_le_bytes(),
    };
    zeroize_bytes(&mut token);
    let mut msg2 = [0u8; MSG2_LEN];
    let outcome = match responder.write_msg2(&X25519, &grant, &mut msg2) {
        Ok(outcome) => outcome,
        Err(e) => return fss.fail(ctx, &format!("noise_ik: Message 2 refused: {e:?}")),
    };
    state.msg2 = msg2.to_vec();
    state.done = done_bytes(&outcome);
    let parent = [verified.delegated_parent_serial, verified.delegated_parent_uid];
    for word in [principal, serial, parent[0], parent[1]] {
        state.done.extend_from_slice(&word.to_le_bytes());
    }
    state.done.extend_from_slice(&groups.to_le_bytes());
    state.done.extend_from_slice(&epoch.to_le_bytes());
    state.done.push(cert_flags);
    state.step = 1;
    // The grant this server signed, for every verified peer: the `attr` rpc
    // is how a service (meshsession) reads it after `done`.
    fss.attr.push(AttrKind::Nameval, "peeruid", principal.to_string());
    fss.attr.push(AttrKind::Nameval, "peerserial", serial.to_string());
    fss.attr.push(AttrKind::Nameval, "peermask", format!("0x{groups:x}"));
    fss.attr.push(AttrKind::Nameval, "peerflags", cert_flags.to_string());
    fss.attr.push(AttrKind::Nameval, "peerepoch", epoch.to_string());
    if parent[0] != 0 {
        fss.attr.push(AttrKind::Nameval, "peerissuer", parent[0].to_string());
    }
    if let Some((name, group_names)) = login {
        fss.ai = Some(AuthInfo {
            cuid: name.clone().into_bytes(),
            suid: name.clone().into_bytes(),
            cap: Vec::new(),
            secret: outcome.session_secret.to_vec(),
        });
        fss.haveai = true;
        fss.attr.push(AttrKind::Nameval, "peeruser", &name);
        if !group_names.is_empty() {
            fss.attr.push(AttrKind::Nameval, "peergroups", &group_names);
        }
    }
    fss.phase = Phase::Proto(0);
    RpcOutcome::Ok
}

/// The verified user directory for `dom`, or `None` when no `mesh_users`
/// key names one.  A configured directory that fails to verify is an error,
/// so the handshake fails closed.  The highest accepted `seq` is kept on the
/// key, so an older signed directory is refused as a rollback.
pub(crate) fn load_users<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    kid: Option<u16>,
    ca_pub: &[u8; 32],
) -> Result<Option<UserDirectory>, String> {
    let Some(key) = find_key(ctx, ProtoKind::MeshUsers, dom, "") else {
        return Ok(None);
    };
    let Some(path) = key.attr.find_val("path") else {
        return Err("mesh_users has no path".to_string());
    };
    let sig_path = key.attr.find_val("sig").map_or_else(|| format!("{path}.sig"), str::to_string);
    let floor = match key.attr.find_val("seq") {
        Some(v) => v.parse::<u64>().map_err(|_| format!("mesh_users seq={v} is not a u64"))?,
        None => 0,
    };
    let body = ctx.env.read_file(path).map_err(|e| format!("users read failed: {e}"))?;
    let sig = ctx.env.read_file(&sig_path).map_err(|e| format!("users read failed: {e}"))?;
    let verified = verify_signed(&DalekEd25519, &sig, &body, dom, floor, |k| {
        kid.is_none_or(|kid| kid == k).then_some(*ca_pub)
    })
    .map_err(|e| format!("users directory refused: {e}"))?;
    if verified.seq > floor {
        ctx.ring.set_attr(key.id, "seq", &verified.seq.to_string());
    }
    Ok(Some(verified.directory))
}

fn copy_out(_fss: &mut FsState, out: &mut [u8], bytes: &[u8]) -> RpcOutcome {
    if out.len() < bytes.len() {
        return RpcOutcome::Toosmall(bytes.len());
    }
    out[..bytes.len()].copy_from_slice(bytes);
    RpcOutcome::OkBytes(bytes.len())
}

fn done_bytes(outcome: &HandshakeOutcome) -> Vec<u8> {
    let mut done = Vec::with_capacity(DONE_LEN);
    done.extend_from_slice(&*outcome.session_secret);
    done.extend_from_slice(&outcome.cap_grant.cap_token);
    done.extend_from_slice(&outcome.peer_node_id);
    done
}

fn cap_token<E: Env>(env: &mut E, principal: u32, serial: u32, epoch: u16) -> [u8; 32] {
    let mut key = random32(env);
    let mut message = [0u8; 10];
    message[..4].copy_from_slice(&principal.to_le_bytes());
    message[4..8].copy_from_slice(&serial.to_le_bytes());
    message[8..10].copy_from_slice(&epoch.to_le_bytes());
    let token = crypto::mac::blake3_keyed(&key, &message);
    zeroize_bytes(&mut key);
    token
}

/// The revocations alone (the beacon's view; freshness is not its call).
pub(crate) fn load_crl<E: Env>(
    ctx: &mut CoreCtx<'_, E>,
    dom: &str,
    ca_pub: &[u8; 32],
) -> Result<RoaringCrl, String> {
    crate::crlview::load(ctx, dom, ca_pub).map(|v| v.crl)
}
