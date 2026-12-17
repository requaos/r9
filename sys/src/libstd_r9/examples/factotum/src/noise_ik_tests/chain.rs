//! `noise_ik` through a delegated authority: client and server each with
//! their own ring, so the server's verdict is the one under test.

use super::*;
use crypto::cert::{PresentedAuthority, authority_binding_id};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, ClientAuthPayload, InitiatorHandshake, MSG1_LEN, msg1_len,
};

const SUB_SEED: [u8; 32] = [0x61; 32];
const SUB2_SEED: [u8; 32] = [0x71; 32];
const SUB_SERIAL: u32 = 502;
const SUB_UID: u32 = 1006;

#[allow(clippy::too_many_arguments)]
fn mint(
    signer: &[u8; 32],
    kid: u16,
    serial: u32,
    uid: u32,
    flags: u8,
    dom: &str,
    x25519_pub: [u8; 32],
    sign_pub: Option<[u8; 32]>,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le =
        if flags & CertFlags::AUTHORITY != 0 { u64::MAX } else { 3 }.to_le_bytes();
    cert.domain_hash = hash_auth_domain(dom);
    cert.node_id = match sign_pub {
        Some(p) => authority_binding_id(&x25519_pub, &p),
        None => node_id_from_pubkey(&x25519_pub),
    };
    cert.static_x25519_pub = x25519_pub;
    cert.sign_in_place(&DalekEd25519, signer);
    cert
}

fn authority(
    seed: &[u8; 32],
    signer: &[u8; 32],
    kid: u16,
    serial: u32,
    flags: u8,
    dom: &str,
) -> PresentedAuthority {
    let sign_pub = DalekEd25519.pubkey_from_seed(seed);
    let x = X25519.pubkey_from_secret(&[seed[0] ^ 0xff; 32]);
    (mint(signer, kid, serial, SUB_UID, flags, dom, x, Some(sign_pub)), sign_pub)
}

fn sub() -> PresentedAuthority {
    authority(&SUB_SEED, &AUTHORITY_SEED, 1, SUB_SERIAL, CertFlags::AUTHORITY, DOM)
}

fn client_cert(signer: &[u8; 32], kid: u16) -> MeshCert {
    let x = X25519.pubkey_from_secret(&CLIENT_SEED);
    mint(signer, kid, 701, 1001, CertFlags::NODE, DOM, x, None)
}

fn ca_line(kid: bool) -> String {
    let kid = if kid { "kid=1 " } else { "" };
    format!("key proto=mesh_ca dom={DOM} {kid}epoch=1 pub={}", authority_pub_hex())
}

fn client(cert: &MeshCert, chain: Option<&PresentedAuthority>) -> Ctx {
    let mut ctx = Ctx::new();
    ctx.ctl(&ca_line(true));
    let mut id = format!(
        "key proto=mesh_id role=client dom={DOM} cert={} !priv={}",
        hex(&cert.to_bytes()),
        hex(&CLIENT_SEED)
    );
    if let Some((c, p)) = chain {
        id = format!("{id} subca={} subca_pub={}", hex(&c.to_bytes()), hex(p));
    }
    ctx.ctl(&id);
    ctx.ctl(&format!(
        "key proto=mesh_peer dom={DOM} node={} rs={} !psk={}",
        node_hex(SERVER_SEED),
        hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
        hex(&PSK)
    ));
    ctx
}

fn server(kid: bool) -> Ctx {
    let mut ctx = Ctx::new();
    ctx.ctl(&ca_line(kid));
    ctx.ctl(&format!("key proto=mesh_id role=server dom={DOM} !priv={}", hex(&SERVER_SEED)));
    ctx.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)));
    ctx
}

fn client_msg1(ctx: &mut Ctx) -> Vec<u8> {
    let mut fss = FsState::new("glenda".to_string());
    let start =
        format!("start proto=noise_ik role=client dom={DOM} node={}", node_hex(SERVER_SEED));
    assert_eq!(ctx.rpc(&mut fss, start.as_bytes()), b"ok");
    strip(&ctx.rpc(&mut fss, b"read"), b"ok write ").to_vec()
}

/// A Message 1 built outside factotum, for chains its key cannot hold.
fn forged_msg1(cert: &MeshCert, chain: &[PresentedAuthority]) -> Vec<u8> {
    let mut init = InitiatorHandshake::new(
        &X25519,
        b"9P2000.aead/factotum",
        CLIENT_SEED,
        [0x5a; 32],
        X25519.pubkey_from_secret(&SERVER_SEED),
        PSK,
    );
    let payload = ClientAuthPayload {
        auth_flags: AUTH_FLAG_HAS_CERT,
        reserved: [0; 3],
        client_epoch_le: 1u16.to_le_bytes(),
        mount_flags_le: [0; 2],
        nonce_salt: [0; 8],
        cert: *cert,
    };
    let mut msg1 = vec![0u8; msg1_len(chain.len())];
    init.write_msg1_chained(&X25519, &payload, chain, &mut msg1).expect("Message 1");
    msg1
}

/// Feed Message 1 to the server: its `done` and `attr`, or its refusal.
fn serve(ctx: &mut Ctx, start: &str, msg1: &[u8]) -> Result<(Vec<u8>, String), String> {
    let mut fss = FsState::new("glenda".to_string());
    let started = ctx.rpc(&mut fss, start.as_bytes());
    if started != b"ok" {
        return Err(String::from_utf8_lossy(&started).into_owned());
    }
    let mut write = b"write ".to_vec();
    write.extend_from_slice(msg1);
    let reply = ctx.rpc(&mut fss, &write);
    if reply != b"ok" {
        return Err(String::from_utf8_lossy(&reply).into_owned());
    }
    assert!(ctx.rpc(&mut fss, b"read").starts_with(b"ok write "));
    let done = ctx.rpc(&mut fss, b"read");
    let attr = String::from_utf8_lossy(&ctx.rpc(&mut fss, b"attr")).into_owned();
    Ok((strip(&done, b"ok done ").to_vec(), attr))
}

fn serve_plain(ctx: &mut Ctx, msg1: &[u8]) -> Result<(Vec<u8>, String), String> {
    serve(ctx, &format!("start proto=noise_ik role=server dom={DOM}"), msg1)
}

fn grant_words(done: &[u8]) -> [u32; 4] {
    let g = &done[80..];
    core::array::from_fn(|i| u32::from_le_bytes(g[4 * i..4 * i + 4].try_into().unwrap()))
}

#[test]
fn a_root_signed_client_still_sends_the_296_byte_message() {
    let cert = client_cert(&AUTHORITY_SEED, 1);
    let msg1 = client_msg1(&mut client(&cert, None));
    assert_eq!(msg1.len(), MSG1_LEN);
    let (done, attr) = serve_plain(&mut server(true), &msg1).expect("served");
    assert_eq!(grant_words(&done), [1001, 701, 0, 0]);
    assert!(!attr.contains("peerissuer"), "{attr}");
    let (done, _) = serve_plain(&mut server(false), &msg1).expect("no kid pinned");
    assert_eq!(grant_words(&done)[1], 701);
}

#[test]
fn a_delegated_client_presents_its_issuer_and_the_grant_names_it() {
    let cert = client_cert(&SUB_SEED, SUB_SERIAL as u16);
    let msg1 = client_msg1(&mut client(&cert, Some(&sub())));
    assert_eq!(msg1.len(), msg1_len(1));
    let (done, attr) = serve_plain(&mut server(true), &msg1).expect("served");
    assert_eq!(grant_words(&done), [1001, 701, SUB_SERIAL, SUB_UID]);
    assert!(attr.contains(&format!("peerissuer={SUB_SERIAL}")), "{attr}");

    let err = serve_plain(&mut server(false), &msg1).unwrap_err();
    assert!(err.contains("UnknownIssuerKey"), "a chain needs mesh_ca kid=: {err}");

    let err = serve_plain(&mut server(true), &forged_msg1(&cert, &[])).unwrap_err();
    assert!(err.contains("SignatureInvalid"), "without its issuer it does not verify: {err}");
}

#[test]
fn a_revoked_issuer_is_refused_by_serial_and_by_principal() {
    let cert = client_cert(&SUB_SEED, SUB_SERIAL as u16);
    let msg1 = client_msg1(&mut client(&cert, Some(&sub())));
    let mut srv = server(true);
    srv.ctl(&format!("key proto=mesh_crl dom={DOM} serials={SUB_SERIAL} floor=0"));
    let err = serve_plain(&mut srv, &msg1).unwrap_err();
    assert!(err.contains(&format!("RevokedSerial({SUB_SERIAL})")), "{err}");

    let mut srv = server(true);
    srv.ctl(&format!("key proto=mesh_crl dom={DOM} uids={SUB_UID} floor=0"));
    let err = serve_plain(&mut srv, &msg1).unwrap_err();
    assert!(err.contains(&format!("RevokedPrincipal({SUB_UID})")), "{err}");
}

#[test]
fn the_client_refuses_to_dial_with_a_revoked_issuer() {
    let cert = client_cert(&SUB_SEED, SUB_SERIAL as u16);
    let mut ctx = client(&cert, Some(&sub()));
    ctx.ctl(&format!("key proto=mesh_crl dom={DOM} serials={SUB_SERIAL} floor=0"));
    let mut fss = FsState::new("glenda".to_string());
    let start =
        format!("start proto=noise_ik role=client dom={DOM} node={}", node_hex(SERVER_SEED));
    let reply = String::from_utf8_lossy(&ctx.rpc(&mut fss, start.as_bytes())).into_owned();
    assert!(
        reply.contains("own issuer refused") && reply.contains("RevokedSerial(502)"),
        "{reply}"
    );
}

#[test]
fn a_leaf_signed_by_a_non_authority_is_refused() {
    let not_ca = authority(&SUB_SEED, &AUTHORITY_SEED, 1, SUB_SERIAL, CertFlags::NODE, DOM);
    let cert = client_cert(&SUB_SEED, SUB_SERIAL as u16);
    let msg1 = client_msg1(&mut client(&cert, Some(&not_ca)));
    let err = serve_plain(&mut server(true), &msg1).unwrap_err();
    assert!(err.contains("MissingRequiredRole(4)"), "{err}");
}

#[test]
fn an_issuer_from_another_domain_is_refused() {
    let foreign =
        authority(&SUB_SEED, &AUTHORITY_SEED, 1, SUB_SERIAL, CertFlags::AUTHORITY, "other.dom");
    let cert = client_cert(&SUB_SEED, SUB_SERIAL as u16);
    let err = serve_plain(&mut server(true), &forged_msg1(&cert, &[foreign])).unwrap_err();
    assert!(err.contains("DomainMismatch"), "{err}");

    let x = X25519.pubkey_from_secret(&CLIENT_SEED);
    let leaf = mint(&SUB_SEED, SUB_SERIAL as u16, 701, 1001, CertFlags::NODE, "other.dom", x, None);
    let err = serve_plain(&mut server(true), &forged_msg1(&leaf, &[sub()])).unwrap_err();
    assert!(err.contains("DomainMismatch"), "{err}");
}

#[test]
fn a_second_level_delegate_is_refused_and_an_over_long_chain_never_parses() {
    let sub2 = authority(&SUB2_SEED, &SUB_SEED, SUB_SERIAL as u16, 601, CertFlags::AUTHORITY, DOM);
    let cert = client_cert(&SUB2_SEED, 601);
    let err = serve_plain(&mut server(true), &forged_msg1(&cert, &[sub2, sub()])).unwrap_err();
    assert!(err.contains("SubDelegationForbidden"), "{err}");

    let mut long = forged_msg1(&cert, &[sub2, sub()]);
    long.extend_from_slice(&[0u8; crypto::cert::DELEGATED_AUTH_RECORD_LEN]);
    let err = serve_plain(&mut server(true), &long).unwrap_err();
    assert!(err.contains("phase error"), "three authorities exceed the bound: {err}");
}

#[test]
fn a_stale_crl_refuses_serving_a_delegated_client_except_at_the_console() {
    let serials = RoaringSet::from_values([]).to_bytes();
    let uids = RoaringSet::from_values([]).to_bytes();
    let header = SignedCrlHeader::sign(
        &DalekEd25519,
        &AUTHORITY_SEED,
        1,
        2,
        0,
        &hash_auth_domain(DOM),
        &serials,
        &uids,
    );
    let mut raw = header.to_bytes().to_vec();
    raw.extend_from_slice(&serials);
    raw.extend_from_slice(&uids);
    let path = "/n/dom/example.dom/revoked.roar";

    let cert = client_cert(&SUB_SEED, SUB_SERIAL as u16);
    let msg1 = client_msg1(&mut client(&cert, Some(&sub())));
    let mut srv = server(true);
    srv.env.files.insert(path.to_string(), raw);
    srv.ctl(&format!("key proto=mesh_crl dom={DOM} path={path}"));
    let err = serve_plain(&mut srv, &msg1).unwrap_err();
    assert!(err.contains("publishes no epoch") && err.contains("mesh serving refused"), "{err}");

    let console = format!("start proto=noise_ik role=server dom={DOM} login=console");
    let (done, _) = serve(&mut srv, &console, &msg1).expect("the console loopback is served");
    assert_eq!(grant_words(&done)[2], SUB_SERIAL);
}
