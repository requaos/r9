use std::net::IpAddr;

use beacon::{
    canonical_req_groups, BeaconConfig, BeaconMachine, CredentialIdentity, IdSet64, LocalAddr,
    MeshBeacon, Signer, BEACON_FIXED_LEN, BEACON_MAGIC, BEACON_MAX_FRAME_LEN, BEACON_MAX_SET_LEN,
    BEACON_MAX_TBS_LEN, BEACON_MIN_FRAME_LEN, BEACON_SET_LIMITS, BEACON_SIG_LEN,
    BEACON_SIGN_LABEL,
};
use crypto::identity::{
    BundledCertificate, CertificateFields, CertificateRef, Domain, IssuerId, KeyId,
    ParsedCredential, Serial, Subject,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::node_id_from_pubkey;

const SEED: [u8; 32] = [0x42; 32];
const CA_SEED: [u8; 32] = [0x11; 32];
const DOM: &str = "lab.r9";
const ISSUER: [u8; 16] = [0x7c; 16];

fn set(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

fn padded(text: &str) -> [u8; 16] {
    let raw = text.as_bytes();
    assert!(raw.len() <= 16);
    let mut out = [0u8; 16];
    out[..raw.len()].copy_from_slice(raw);
    out
}

fn parse_hex(text: &str) -> Vec<u8> {
    assert_eq!(text.len() % 2, 0);
    let mut out = Vec::with_capacity(text.len() / 2);
    for i in (0..text.len()).step_by(2) {
        out.push(u8::from_str_radix(&text[i..i + 2], 16).unwrap());
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn base_beacon(req_groups: IdSet64) -> MeshBeacon {
    MeshBeacon {
        magic: BEACON_MAGIC,
        epoch: 3,
        nonce: 0x0102_0304_0506_0708,
        node_id: [0xa4; 16],
        domain_hash: [0x5b; 16],
        res_class: padded("gpu"),
        res_instance: padded("compute"),
        issuer_id: ISSUER,
        serial: (1u64 << 32) + 42,
        hop_limit: 4,
        addr_family: 6,
        port: 564,
        net_addr: [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        frame_bytes: 0,
        reserved: [0; 6],
        req_groups,
        signature: [0; 64],
    }
}

fn ordinary_set() -> IdSet64 {
    set(&[0, 63, 64, 8192, (1u64 << 32) + 1, (1u64 << 53) + 1, u64::MAX])
}

fn max_set_984() -> IdSet64 {
    let mut ids = Vec::new();
    for high in 1..=52u64 {
        let base = high << 32;
        if high <= 8 {
            ids.extend([base | 7, base | 8, base | 9]);
        } else {
            ids.push(base);
        }
    }
    let set = IdSet64::from_sorted_unique(&ids).unwrap();
    assert_eq!(set.encoded_len().unwrap(), BEACON_MAX_SET_LEN);
    set
}

fn pubkey() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&SEED)
}

fn accepted(frame: &[u8]) -> bool {
    matches!(MeshBeacon::decode_wire(frame), Ok(beacon) if beacon.verify(&pubkey()))
}

#[test]
fn canonical_constants_and_reexport_are_the_owner_types() {
    let frame: beacon::MeshBeacon = base_beacon(IdSet64::new());
    fn owner_typed(_: &crypto::beacon::MeshBeacon) {}
    owner_typed(&frame);

    assert_eq!(BEACON_MAGIC, *b"R9BEACON");
    assert_eq!(BEACON_SIGN_LABEL, b"r9 mesh beacon sig\0");
    assert_eq!(BEACON_FIXED_LEN, 136);
    assert_eq!(BEACON_SIG_LEN, 64);
    assert_eq!(BEACON_MIN_FRAME_LEN, 232);
    assert_eq!(BEACON_MAX_SET_LEN, 984);
    assert_eq!(BEACON_MAX_FRAME_LEN, 1184);
    assert_eq!(BEACON_MAX_TBS_LEN, 1120);
    assert_eq!(
        BEACON_SET_LIMITS,
        crypto::beacon::Limits {
            bytes: 984,
            buckets: 52,
            containers: 94,
            members: 1_048_576,
            charge: 16_384,
        }
    );
}

#[test]
fn golden_canonical_writer_frames_decode_and_verify() {
    const MIN_TBS_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db8000000000000000000000001e80000000000000000005239494453455400200000000000000000000000000000000000000000000000";
    const MIN_WIRE_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db8000000000000000000000001e80000000000000000005239494453455400200000000000000000000000000000000000000000000000c583987afe50488a865e96d48547baf95d9fe638be5d52680d8352867521107f35af36d20502395145814b0431faa04450e20352066e975f65ba5d04e2329907";
    const ORD_TBS_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db80000000000000000000000013601000000000000000052394944534554006e00000000000000040000000000000007000000000000000000000001000000000000000300080000003f0040000020010000000100000000000000000002000100000020000100000000000000000002000100ffffffff01000000ffff000000000200ffff";
    const ORD_WIRE_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db80000000000000000000000013601000000000000000052394944534554006e00000000000000040000000000000007000000000000000000000001000000000000000300080000003f0040000020010000000100000000000000000002000100000020000100000000000000000002000100ffffffff01000000ffff000000000200fffff1c312d5ad255e28c93feb5c4b16fa1edeb1d56faf640a80573f9ccb851f8b580fb573a6dc21a51b5bc85a376bf4c7c9d297af1e59c67733d1731e6c32a00e0f";

    let (_, min_wire) = {
        let mut b = base_beacon(IdSet64::new());
        b.sign(&SEED).unwrap();
        (b.clone(), b.encode_wire().unwrap())
    };
    assert_eq!(hex(&min_wire), MIN_WIRE_HEX);
    let min = MeshBeacon::decode_wire(&min_wire).unwrap();
    assert_eq!(hex(&min.encode_tbs().unwrap()), MIN_TBS_HEX);
    assert!(min.verify(&pubkey()));
    assert_eq!(min.serial, (1u64 << 32) + 42);
    assert!(min.req_groups.is_empty());

    let (_, ord_wire) = {
        let mut b = base_beacon(ordinary_set());
        b.sign(&SEED).unwrap();
        (b.clone(), b.encode_wire().unwrap())
    };
    assert_eq!(hex(&ord_wire), ORD_WIRE_HEX);
    let ord = MeshBeacon::decode_wire(&ord_wire).unwrap();
    assert_eq!(hex(&ord.encode_tbs().unwrap()), ORD_TBS_HEX);
    assert!(ord.verify(&pubkey()));
    assert_eq!(ord.serial, (1u64 << 32) + 42);
    assert_eq!(ord.req_groups.len(), 7);
    assert!(ord.admits(&ordinary_set()));
    assert!(!ord.admits(&set(&[0, 63, 64])));
    assert_eq!(parse_hex(MIN_WIRE_HEX), min_wire);
    assert_eq!(parse_hex(ORD_WIRE_HEX), ord_wire);
}

#[test]
fn max_frame_is_1184_and_bounds_reject_outside_232_1184() {
    let required = max_set_984();
    assert_eq!(canonical_req_groups(&required).unwrap().len(), BEACON_MAX_SET_LEN);
    let mut b = base_beacon(required);
    b.sign(&SEED).unwrap();
    let wire = b.encode_wire().unwrap();
    assert_eq!(wire.len(), BEACON_MAX_FRAME_LEN);
    assert_eq!(wire.len(), 1184);
    assert_eq!(&wire[..8], b"R9BEACON");
    assert_eq!(&wire[126..130], &1184u32.to_le_bytes());
    let tbs = b.encode_tbs().unwrap();
    assert_eq!(tbs.len(), BEACON_MAX_TBS_LEN);
    assert_eq!(tbs.len(), 1120);
    let decoded = MeshBeacon::decode_wire(&wire).unwrap();
    assert!(decoded == b);
    assert!(decoded.verify(&pubkey()));

    let mut over = wire.clone();
    over.push(0);
    assert!(MeshBeacon::decode_wire(&over).is_err());
    assert!(MeshBeacon::decode_wire(&vec![0u8; BEACON_MAX_FRAME_LEN + 1]).is_err());
    assert!(MeshBeacon::decode_wire(&vec![0u8; BEACON_MIN_FRAME_LEN - 1]).is_err());
    assert!(MeshBeacon::decode_wire(&wire[..BEACON_MIN_FRAME_LEN - 1]).is_err());

    let mut too_big_ids = Vec::new();
    for high in 1..=53u64 {
        too_big_ids.push(high << 32);
    }
    let too_big = IdSet64::from_sorted_unique(&too_big_ids).unwrap();
    assert!(too_big.encoded_len().unwrap() > BEACON_MAX_SET_LEN);
    assert!(canonical_req_groups(&too_big).is_err());
    let too_big_beacon = base_beacon(too_big);
    assert!(too_big_beacon.encode_tbs().is_err());
    assert!(too_big_beacon.encode_wire().is_err());
}

#[test]
fn every_bit_flip_is_rejected_on_min_ordinary_and_max_frames() {
    for required in [IdSet64::new(), ordinary_set(), max_set_984()] {
        let mut b = base_beacon(required);
        b.sign(&SEED).unwrap();
        let wire = b.encode_wire().unwrap();
        assert!(accepted(&wire));
        for byte in 0..wire.len() {
            for bit in 0..8 {
                let mut flipped = wire.clone();
                flipped[byte] ^= 1 << bit;
                assert!(!accepted(&flipped), "accepted flip at byte {byte} bit {bit}");
            }
        }
    }
}

#[test]
fn old_beacon_encodings_masks_and_narrow_serial_are_rejected() {
    const OLD_MAGIC: &[u8; 6] = b"R9MSH1";
    const OLD_VERSION: u16 = 1;
    const OLD_TBS_LEN: usize = 144;
    const OLD_FRAME_LEN: usize = 208;
    const OLD_LABEL: &[u8] = b"r9 mesh beacon sig";

    let mut old_208 = vec![0u8; OLD_FRAME_LEN];
    old_208[..6].copy_from_slice(OLD_MAGIC);
    old_208[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
    assert!(MeshBeacon::decode_wire(&old_208).is_err());
    assert!(MeshBeacon::decode_tbs(&old_208[..OLD_TBS_LEN]).is_err());

    let mut canonical = base_beacon(ordinary_set());
    canonical.sign(&SEED).unwrap();
    let canonical = canonical.encode_wire().unwrap();
    assert!(accepted(&canonical));

    let mut old_magic = canonical.clone();
    old_magic[..6].copy_from_slice(OLD_MAGIC);
    old_magic[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
    assert_eq!(MeshBeacon::decode_wire(&old_magic), Err(beacon::WireError::Magic));

    let mut version_in_place = canonical.clone();
    version_in_place[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
    assert_eq!(MeshBeacon::decode_wire(&version_in_place), Err(beacon::WireError::Magic));

    let mut old_label_beacon = base_beacon(ordinary_set());
    let tbs = old_label_beacon.encode_tbs().unwrap();
    old_label_beacon.signature = DalekEd25519.try_sign(&SEED, OLD_LABEL, &tbs).unwrap();
    assert!(!old_label_beacon.verify(&pubkey()));
    let label_sig = DalekEd25519.try_sign(&SEED, BEACON_SIGN_LABEL, &tbs).unwrap();
    assert_ne!(label_sig, old_label_beacon.signature);
    old_label_beacon.signature = label_sig;
    assert!(old_label_beacon.verify(&pubkey()));

    let mut old_set_magic = canonical.clone();
    old_set_magic[136..144].copy_from_slice(b"R9IDSET1");
    assert_eq!(MeshBeacon::decode_wire(&old_set_magic), Err(beacon::WireError::Set));

    let mut zero_serial = base_beacon(IdSet64::new());
    zero_serial.serial = 0;
    assert_eq!(zero_serial.encode_tbs(), Err(beacon::WireError::ZeroField));
    let mut zero_domain = base_beacon(IdSet64::new());
    zero_domain.domain_hash = [0; 16];
    assert_eq!(zero_domain.encode_tbs(), Err(beacon::WireError::ZeroField));
    let mut zero_issuer = base_beacon(IdSet64::new());
    zero_issuer.issuer_id = [0; 16];
    assert_eq!(zero_issuer.encode_tbs(), Err(beacon::WireError::ZeroField));
    let mut zero_node = base_beacon(IdSet64::new());
    zero_node.node_id = [0; 16];
    assert_eq!(zero_node.encode_tbs(), Err(beacon::WireError::ZeroField));

    let mut reserved = canonical.clone();
    reserved[130] = 1;
    assert_eq!(MeshBeacon::decode_wire(&reserved), Err(beacon::WireError::Reserved));

    let bad_mask = vec!["-g".to_string(), "0x0004".to_string()];
    assert!(beacon::parse_args(&bad_mask).is_err());
    let bad_serial_flag = vec!["-s".to_string(), "101".to_string()];
    assert!(beacon::parse_args(&bad_serial_flag).is_err());

    let full_serial = beacon::parse_args(&[
        "-g".to_string(),
        "4294967297".to_string(),
        "--node".to_string(),
        "a4".repeat(16),
        "--issuer".to_string(),
        hex(&ISSUER),
        "--serial".to_string(),
        "4294967338".to_string(),
    ])
    .unwrap();
    assert_eq!(full_serial.identity.unwrap().serial, (1u64 << 32) + 42);
    assert_eq!(full_serial.req_groups.iter().collect::<Vec<_>>(), vec![4_294_967_297]);
}

struct DalekSigner;

impl Signer for DalekSigner {
    fn sign(&self, tbs: &[u8]) -> Result<[u8; 64], String> {
        DalekEd25519
            .try_sign(&SEED, BEACON_SIGN_LABEL, tbs)
            .ok_or_else(|| "sign failed".to_string())
    }
}

#[test]
fn beacon_machine_signs_the_verified_leaf_reference_and_bound_key() {
    let static_seed = [3u8; 32];
    let static_pub = X25519.pubkey_from_secret(&static_seed);
    let node_id = node_id_from_pubkey(&static_pub);
    let reference = CertificateRef {
        domain: Domain::from_name(DOM),
        issuer_id: IssuerId::new(ISSUER).unwrap(),
        serial: Serial::new((1u64 << 32) + 42).unwrap(),
    };
    let fields = CertificateFields {
        reference,
        issuer_kid: KeyId::new(7).unwrap(),
        valid_from: 1,
        expires: u16::MAX,
        static_x25519_pub: static_pub,
        beacon_signing_pub: pubkey(),
        subject: Subject::Node,
    };
    let leaf = BundledCertificate::sign(fields, &ordinary_set(), &CA_SEED).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    let identity = CredentialIdentity::from_credential_bytes(&credential.to_bytes().unwrap()).unwrap();
    assert_eq!(identity.node_id, node_id);
    assert_eq!(identity.reference, reference);

    let config = BeaconConfig::from_identity(
        &identity,
        "gpu",
        "compute",
        ordinary_set(),
        564,
        4,
    )
    .unwrap();
    assert_eq!(config.leaf_reference(), reference);
    let mut machine = BeaconMachine::new(config, 1, 10);
    let local = LocalAddr::new("169.254.9.1".parse::<IpAddr>().unwrap(), 3);
    let cycle = machine.poll(0, local, &DalekSigner).unwrap().unwrap();
    assert_eq_wire_bounds(&cycle.wire);
    let decoded = MeshBeacon::decode_wire(&cycle.wire).unwrap();
    assert_eq!(decoded.node_id, node_id);
    assert_eq!(decoded.domain_hash, reference.domain.0);
    assert_eq!(decoded.issuer_id, *reference.issuer_id.as_bytes());
    assert_eq!(decoded.serial, reference.serial.get());
    assert_eq!(decoded.req_groups.len(), 7);
    let leaf_cert = ParsedCredential::from_bytes(&credential.to_bytes().unwrap()).unwrap();
    let leaf = leaf_cert.leaf();
    assert_eq!(leaf.fields.reference, decoded_leaf_reference(&decoded));
    let bound_key = leaf.beacon_signing_pub().unwrap();
    assert!(decoded.verify(bound_key));
    let other_seed = [0x99; 32];
    let other_pub = DalekEd25519.pubkey_from_seed(&other_seed);
    assert!(!decoded.verify(&other_pub));
}

fn assert_eq_wire_bounds(wire: &[u8]) {
    assert!((BEACON_MIN_FRAME_LEN..=BEACON_MAX_FRAME_LEN).contains(&wire.len()));
    assert_eq!(&wire[..8], b"R9BEACON");
}

fn decoded_leaf_reference(beacon: &MeshBeacon) -> CertificateRef {
    CertificateRef {
        domain: Domain(beacon.domain_hash),
        issuer_id: IssuerId::new(beacon.issuer_id).unwrap(),
        serial: Serial::new(beacon.serial).unwrap(),
    }
}
