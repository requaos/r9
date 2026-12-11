//! Host pins for `Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3` (DIST-14,
//! `docs/factotum-mesh-bringup.md` §4 and
//! `docs/meshcerts_roaringbitmap_crl_integration.md` §2).

use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, hash_auth_domain,
};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, CapGrant, ClientAuthPayload, Dh25519, InitiatorHandshake, MSG1_LEN,
    MSG2_LEN, NoiseError, ResponderHandshake, X25519, node_id_from_pubkey,
};

const PROLOGUE: &[u8] = b"9P2000.aead/factotum";
const CLIENT_STATIC: [u8; 32] = [0x01; 32];
const CLIENT_EPHEM: [u8; 32] = [0x02; 32];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
const SERVER_EPHEM: [u8; 32] = [0x04; 32];
const PSK: [u8; 32] = [0x05; 32];
const AUTHORITY_SEED: [u8; 32] = [0x11; 32];
const DOMAIN: &str = "example.dom";

fn client_pub() -> [u8; 32] {
    X25519.pubkey_from_secret(&CLIENT_STATIC)
}

fn server_pub() -> [u8; 32] {
    X25519.pubkey_from_secret(&SERVER_STATIC)
}

fn cert() -> MeshCert {
    let static_pub = client_pub();
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = CertFlags::NODE;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = 0x0102u16.to_le_bytes();
    cert.serial_id_le = 9u32.to_le_bytes();
    cert.principal_uid_le = 1001u32.to_le_bytes();
    cert.groups_mask_le = 3u64.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOMAIN);
    cert.node_id = node_id_from_pubkey(&static_pub);
    cert.static_x25519_pub = static_pub;
    cert.sign_in_place(&DalekEd25519, &AUTHORITY_SEED);
    cert
}

fn auth_payload() -> ClientAuthPayload {
    ClientAuthPayload {
        auth_flags: AUTH_FLAG_HAS_CERT,
        reserved: [0; 3],
        client_epoch_le: 1u16.to_le_bytes(),
        mount_flags_le: 0u16.to_le_bytes(),
        nonce_salt: [0x44; 8],
        cert: cert(),
    }
}

fn cap_grant() -> CapGrant {
    CapGrant {
        cap_token: [0xAB; 32],
        principal_uid_le: 1001u32.to_le_bytes(),
        cert_serial_le: 9u32.to_le_bytes(),
        groups_mask_le: 3u64.to_le_bytes(),
    }
}

fn initiator(psk: [u8; 32], remote_static: [u8; 32]) -> InitiatorHandshake {
    InitiatorHandshake::new(
        &X25519,
        PROLOGUE,
        CLIENT_STATIC,
        CLIENT_EPHEM,
        remote_static,
        psk,
    )
}

fn responder(psk: [u8; 32]) -> ResponderHandshake {
    ResponderHandshake::new(&X25519, PROLOGUE, SERVER_STATIC, SERVER_EPHEM, psk)
}

fn write_msg1(init: &mut InitiatorHandshake) -> [u8; MSG1_LEN] {
    let mut msg1 = [0u8; MSG1_LEN];
    init.write_msg1(&X25519, &auth_payload(), &mut msg1)
        .expect("the initiator writes Message 1");
    msg1
}

#[test]
fn noise_ik_roundtrip_derives_matching_session_secret_and_cap_token() {
    assert_eq!(MSG1_LEN, 296);
    assert_eq!(MSG2_LEN, 112);

    let mut init = initiator(PSK, server_pub());
    let msg1 = write_msg1(&mut init);
    let mut resp = responder(PSK);
    let (peer_static, payload) = resp
        .read_msg1(&X25519, &msg1)
        .expect("the responder reads Message 1");
    assert_eq!(peer_static, client_pub(), "the initiator's static key is recovered");
    assert_eq!(payload, auth_payload(), "the certificate payload is authenticated");
    assert_eq!(payload.cert.static_x25519_pub, client_pub());

    let mut msg2 = [0u8; MSG2_LEN];
    let grant = cap_grant();
    let resp_out = resp
        .write_msg2(&X25519, &grant, &mut msg2)
        .expect("the responder writes Message 2");
    let init_out = init
        .read_msg2(&X25519, &msg2)
        .expect("the initiator reads Message 2");

    assert_eq!(
        &*init_out.session_secret, &*resp_out.session_secret,
        "both ends derive the same S_session"
    );
    assert_eq!(init_out.cap_grant, grant, "the initiator receives the cap token and grant");
    assert_eq!(resp_out.cap_grant, grant);
    assert_eq!(init_out.peer_static_pub, server_pub());
    assert_eq!(resp_out.peer_static_pub, client_pub());
    assert_eq!(init_out.peer_node_id, node_id_from_pubkey(&server_pub()));
    assert_eq!(resp_out.peer_node_id, node_id_from_pubkey(&client_pub()));
}

#[test]
fn noise_ik_rejects_single_bit_tampering_on_every_mix() {
    // es: the initiator's ephemeral public key.
    let mut init = initiator(PSK, server_pub());
    let mut msg1 = write_msg1(&mut init);
    msg1[0] ^= 1;
    assert!(responder(PSK).read_msg1(&X25519, &msg1).is_err(), "es tamper is refused");

    // s: the sealed initiator static public key.
    let mut init = initiator(PSK, server_pub());
    let mut msg1 = write_msg1(&mut init);
    msg1[32] ^= 1;
    assert!(responder(PSK).read_msg1(&X25519, &msg1).is_err(), "s tamper is refused");

    // ss: the sealed ClientAuthPayload.
    let mut init = initiator(PSK, server_pub());
    let mut msg1 = write_msg1(&mut init);
    msg1[100] ^= 1;
    assert!(responder(PSK).read_msg1(&X25519, &msg1).is_err(), "ss tamper is refused");

    // ee/se: the responder's ephemeral public key in Message 2.
    let mut init = initiator(PSK, server_pub());
    let msg1 = write_msg1(&mut init);
    let mut resp = responder(PSK);
    resp.read_msg1(&X25519, &msg1).expect("Message 1 reads");
    let mut msg2 = [0u8; MSG2_LEN];
    resp.write_msg2(&X25519, &cap_grant(), &mut msg2).expect("Message 2 writes");
    msg2[0] ^= 1;
    assert!(
        matches!(init.read_msg2(&X25519, &msg2), Err(NoiseError::LowOrderPoint | NoiseError::MacVerificationFailed)),
        "ee/se tamper is refused"
    );

    // The sealed CapGrant in Message 2.
    let mut init = initiator(PSK, server_pub());
    let msg1 = write_msg1(&mut init);
    let mut resp = responder(PSK);
    resp.read_msg1(&X25519, &msg1).expect("Message 1 reads");
    let mut msg2 = [0u8; MSG2_LEN];
    resp.write_msg2(&X25519, &cap_grant(), &mut msg2).expect("Message 2 writes");
    msg2[40] ^= 1;
    assert!(
        matches!(init.read_msg2(&X25519, &msg2), Err(NoiseError::MacVerificationFailed)),
        "the sealed CapGrant tamper is refused"
    );

    // psk: a responder with the wrong pre-shared key cannot be read.
    let mut init = initiator(PSK, server_pub());
    let msg1 = write_msg1(&mut init);
    let mut wrong = responder([0x06; 32]);
    wrong.read_msg1(&X25519, &msg1).expect("Message 1 reads");
    let mut msg2 = [0u8; MSG2_LEN];
    wrong.write_msg2(&X25519, &cap_grant(), &mut msg2).expect("Message 2 writes");
    assert!(
        matches!(init.read_msg2(&X25519, &msg2), Err(NoiseError::MacVerificationFailed)),
        "the psk tamper is refused"
    );

    // A wrong responder static key fails the es mix.
    let mut init = initiator(PSK, [0x07; 32]);
    let msg1 = write_msg1(&mut init);
    assert!(responder(PSK).read_msg1(&X25519, &msg1).is_err(), "a wrong rs is refused");
}
