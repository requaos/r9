use crypto::beacon::{
    BEACON_FIXED_LEN, BEACON_KEY_POP_LABEL, BEACON_MAGIC, BEACON_MAX_FRAME_LEN, BEACON_MAX_SET_LEN,
    BEACON_MAX_TBS_LEN, BEACON_MIN_FRAME_LEN, BEACON_MIN_SET_LEN, BEACON_OFF_ADDR_FAMILY,
    BEACON_OFF_DOMAIN, BEACON_OFF_EPOCH, BEACON_OFF_FRAME_BYTES, BEACON_OFF_HOP_LIMIT,
    BEACON_OFF_ISSUER_ID, BEACON_OFF_MAGIC, BEACON_OFF_NET_ADDR, BEACON_OFF_NODE_ID,
    BEACON_OFF_NONCE, BEACON_OFF_PORT, BEACON_OFF_REQ_GROUPS, BEACON_OFF_RESERVED,
    BEACON_OFF_RES_CLASS, BEACON_OFF_RES_INSTANCE, BEACON_OFF_SERIAL, BEACON_POP_OFF_CHALLENGE,
    BEACON_POP_OFF_DOMAIN, BEACON_POP_OFF_ED25519_PUB, BEACON_POP_OFF_ISSUER_ID,
    BEACON_POP_OFF_ISSUER_KID, BEACON_POP_OFF_NODE_ID, BEACON_POP_OFF_RESERVED,
    BEACON_POP_OFF_X25519_PUB, BEACON_POP_TBS_LEN, BEACON_SET_LIMITS, BEACON_SIG_LEN,
    BEACON_SIGN_LABEL, BeaconKeyPop, DEFAULT_BEACON_MS, DEFAULT_HOP_LIMIT, IdSet64, Limits,
    MESHSCALE_MAX, MeshBeacon, WireError, groups_admit,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, X25519};
use crypto::mac::node_id_from_pubkey;

const SEED: [u8; 32] = [0x42; 32];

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

fn base_beacon(req_groups: IdSet64) -> MeshBeacon {
    MeshBeacon {
        magic: BEACON_MAGIC,
        epoch: 3,
        nonce: 0x0102_0304_0506_0708,
        node_id: [0xa4; 16],
        domain_hash: [0x5b; 16],
        res_class: padded("gpu"),
        res_instance: padded("compute"),
        issuer_id: [0x7c; 16],
        serial: (1u64 << 32) + 42,
        hop_limit: DEFAULT_HOP_LIMIT,
        addr_family: 6,
        port: 564,
        net_addr: [0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        frame_bytes: 0,
        reserved: [0; 6],
        req_groups,
        signature: [0; 64],
    }
}

fn signed(req_groups: IdSet64) -> (MeshBeacon, Vec<u8>) {
    let mut beacon = base_beacon(req_groups);
    beacon.sign(&SEED).unwrap();
    let wire = beacon.encode_wire().unwrap();
    (beacon, wire)
}

fn pubkey() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&SEED)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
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
    assert_eq!(set.encoded_len().unwrap(), 984);
    set
}

fn ordinary_set() -> IdSet64 {
    set(&[0, 63, 64, 8192, (1u64 << 32) + 1, (1u64 << 53) + 1, u64::MAX])
}

fn mutate<F: FnOnce(&mut [u8])>(wire: &[u8], f: F) -> Vec<u8> {
    let mut out = wire.to_vec();
    f(&mut out);
    out
}

#[test]
fn constants_bounds_and_offsets() {
    assert_eq!(BEACON_MAGIC, *b"R9BEACON");
    assert_eq!(BEACON_MAGIC.len(), 8);
    assert_eq!(BEACON_SIGN_LABEL, b"r9 mesh beacon sig\0");
    assert_eq!(BEACON_SIGN_LABEL.len(), 19);
    assert_eq!(BEACON_KEY_POP_LABEL, b"r9 mesh beacon key pop\0");
    assert_eq!(BEACON_KEY_POP_LABEL.len(), 23);
    assert_eq!(BEACON_FIXED_LEN, 136);
    assert_eq!(BEACON_SIG_LEN, 64);
    assert_eq!(BEACON_MIN_SET_LEN, 32);
    assert_eq!(BEACON_MAX_SET_LEN, 984);
    assert_eq!(BEACON_MIN_FRAME_LEN, 232);
    assert_eq!(BEACON_MIN_FRAME_LEN, BEACON_FIXED_LEN + BEACON_MIN_SET_LEN + BEACON_SIG_LEN);
    assert_eq!(BEACON_MAX_FRAME_LEN, 1184);
    assert_eq!(BEACON_MAX_FRAME_LEN, BEACON_FIXED_LEN + BEACON_MAX_SET_LEN + BEACON_SIG_LEN);
    assert_eq!(BEACON_MAX_TBS_LEN, 1120);
    assert_eq!(BEACON_MAX_TBS_LEN, BEACON_FIXED_LEN + BEACON_MAX_SET_LEN);
    assert_eq!(BEACON_MAX_TBS_LEN + BEACON_SIG_LEN, BEACON_MAX_FRAME_LEN);
    assert_eq!(BEACON_POP_TBS_LEN, 148);
    assert_eq!(BEACON_POP_TBS_LEN, 16 + 16 + 32 + 32 + 16 + 2 + 2 + 32);
    assert_eq!(
        BEACON_SET_LIMITS,
        Limits { bytes: 984, buckets: 52, containers: 94, members: 1_048_576, charge: 16_384 }
    );
    let max_charge =
        BEACON_SET_LIMITS.bytes + 64 * BEACON_SET_LIMITS.buckets + 128 * BEACON_SET_LIMITS.containers;
    assert_eq!(max_charge, 16_344);
    assert!(max_charge <= BEACON_SET_LIMITS.charge);
    assert_eq!(DEFAULT_HOP_LIMIT, 4);
    assert_eq!(DEFAULT_BEACON_MS, 5_000);
    assert_eq!(MESHSCALE_MAX, 1000);

    assert_eq!(BEACON_OFF_MAGIC, 0);
    assert_eq!(BEACON_OFF_EPOCH, 8);
    assert_eq!(BEACON_OFF_NONCE, 10);
    assert_eq!(BEACON_OFF_NODE_ID, 18);
    assert_eq!(BEACON_OFF_DOMAIN, 34);
    assert_eq!(BEACON_OFF_RES_CLASS, 50);
    assert_eq!(BEACON_OFF_RES_INSTANCE, 66);
    assert_eq!(BEACON_OFF_ISSUER_ID, 82);
    assert_eq!(BEACON_OFF_SERIAL, 98);
    assert_eq!(BEACON_OFF_HOP_LIMIT, 106);
    assert_eq!(BEACON_OFF_ADDR_FAMILY, 107);
    assert_eq!(BEACON_OFF_PORT, 108);
    assert_eq!(BEACON_OFF_NET_ADDR, 110);
    assert_eq!(BEACON_OFF_FRAME_BYTES, 126);
    assert_eq!(BEACON_OFF_RESERVED, 130);
    assert_eq!(BEACON_OFF_REQ_GROUPS, 136);
    assert_eq!(BEACON_OFF_RESERVED + 6, BEACON_FIXED_LEN);
    assert_eq!(
        BEACON_OFF_REQ_GROUPS,
        BEACON_OFF_MAGIC
            + 8
            + 2
            + 8
            + 16
            + 16
            + 16
            + 16
            + 16
            + 8
            + 1
            + 1
            + 2
            + 16
            + 4
            + 6
    );
    assert_eq!(
        [
            BEACON_POP_OFF_DOMAIN,
            BEACON_POP_OFF_NODE_ID,
            BEACON_POP_OFF_X25519_PUB,
            BEACON_POP_OFF_ED25519_PUB,
            BEACON_POP_OFF_ISSUER_ID,
            BEACON_POP_OFF_ISSUER_KID,
            BEACON_POP_OFF_RESERVED,
            BEACON_POP_OFF_CHALLENGE,
        ],
        [0, 16, 32, 64, 96, 112, 114, 116]
    );
}

#[test]
fn canonical_vectors() {
    const MIN_TBS_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db8000000000000000000000001e80000000000000000005239494453455400200000000000000000000000000000000000000000000000";
    const MIN_WIRE_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db8000000000000000000000001e80000000000000000005239494453455400200000000000000000000000000000000000000000000000c583987afe50488a865e96d48547baf95d9fe638be5d52680d8352867521107f35af36d20502395145814b0431faa04450e20352066e975f65ba5d04e2329907";
    const ORD_TBS_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db80000000000000000000000013601000000000000000052394944534554006e00000000000000040000000000000007000000000000000000000001000000000000000300080000003f0040000020010000000100000000000000000002000100000020000100000000000000000002000100ffffffff01000000ffff000000000200ffff";
    const ORD_WIRE_HEX: &str = "5239424541434f4e03000807060504030201a4a4a4a4a4a4a4a4a4a4a4a4a4a4a4a45b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b67707500000000000000000000000000636f6d707574650000000000000000007c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c2a000000010000000406340220010db80000000000000000000000013601000000000000000052394944534554006e00000000000000040000000000000007000000000000000000000001000000000000000300080000003f0040000020010000000100000000000000000002000100000020000100000000000000000002000100ffffffff01000000ffff000000000200fffff1c312d5ad255e28c93feb5c4b16fa1edeb1d56faf640a80573f9ccb851f8b580fb573a6dc21a51b5bc85a376bf4c7c9d297af1e59c67733d1731e6c32a00e0f";

    let (_, min_wire) = signed(IdSet64::new());
    let min = MeshBeacon::decode_wire(&min_wire).unwrap();
    let min_tbs = min.encode_tbs().unwrap();
    assert_eq!(hex(&min_tbs), MIN_TBS_HEX);
    assert_eq!(hex(&min_wire), MIN_WIRE_HEX);
    assert_eq!(parse_hex(MIN_WIRE_HEX), min_wire);

    let (_, ord_wire) = signed(ordinary_set());
    let ord = MeshBeacon::decode_wire(&ord_wire).unwrap();
    let ord_tbs = ord.encode_tbs().unwrap();
    assert_eq!(hex(&ord_tbs), ORD_TBS_HEX);
    assert_eq!(hex(&ord_wire), ORD_WIRE_HEX);
    assert_eq!(parse_hex(ORD_WIRE_HEX), ord_wire);

    assert_eq!(min.serial, (1u64 << 32) + 42);
    assert_eq!(ord.serial, (1u64 << 32) + 42);
    assert!(min.req_groups.is_empty());
    assert_eq!(ord.req_groups.len(), 7);
}

#[test]
fn min_frame_roundtrip_and_layout() {
    let (beacon, wire) = signed(IdSet64::new());
    assert_eq!(wire.len(), BEACON_MIN_FRAME_LEN);
    assert_eq!(beacon.frame_bytes, 232);
    assert_eq!(&wire[0..8], b"R9BEACON");
    assert_eq!(wire[8..10], beacon.epoch.to_le_bytes());
    assert_eq!(wire[10..18], beacon.nonce.to_le_bytes());
    assert_eq!(&wire[18..34], &beacon.node_id);
    assert_eq!(&wire[34..50], &beacon.domain_hash);
    assert_eq!(&wire[50..66], &beacon.res_class);
    assert_eq!(&wire[66..82], &beacon.res_instance);
    assert_eq!(&wire[82..98], &beacon.issuer_id);
    assert_eq!(wire[98..106], beacon.serial.to_le_bytes());
    assert_eq!(wire[106], DEFAULT_HOP_LIMIT);
    assert_eq!(wire[107], 6);
    assert_eq!(wire[108..110], 564u16.to_le_bytes());
    assert_eq!(&wire[110..126], &beacon.net_addr);
    assert_eq!(wire[126..130], 232u32.to_le_bytes());
    assert_eq!(&wire[130..136], &[0u8; 6]);
    assert_eq!(&wire[136..168], &empty_set_frame());
    assert_eq!(&wire[168..], &beacon.signature);

    let decoded = MeshBeacon::decode_wire(&wire).unwrap();
    assert_eq!(decoded, beacon);
    assert_eq!(decoded.class_text().unwrap(), "gpu");
    assert_eq!(decoded.instance_text().unwrap(), "compute");
    assert!(decoded.verify(&pubkey()));
    let mut other = pubkey();
    other[0] ^= 1;
    assert!(!decoded.verify(&other));

    let tbs = beacon.encode_tbs().unwrap();
    assert_eq!(tbs.len(), 168);
    assert_eq!(MeshBeacon::decode_tbs(&tbs).unwrap().encode_tbs().unwrap(), tbs);
    assert_eq!(MeshBeacon::decode_tbs(&tbs).unwrap().signature, [0u8; 64]);
    assert_eq!(MeshBeacon::decode_tbs(&wire), Err(WireError::Length));
    assert_eq!(MeshBeacon::decode_tbs(&tbs[..167]), Err(WireError::Length));

    let mut signed_twice = beacon.clone();
    let sig = signed_twice.sign(&SEED).unwrap();
    assert_eq!(sig, beacon.signature);
    assert_eq!(signed_twice.encode_wire().unwrap(), wire);
}

fn empty_set_frame() -> [u8; 32] {
    let mut out = [0u8; 32];
    out[..8].copy_from_slice(b"R9IDSET\0");
    out[8..16].copy_from_slice(&32u64.to_le_bytes());
    out[16..24].copy_from_slice(&0u64.to_le_bytes());
    out[24..32].copy_from_slice(&0u64.to_le_bytes());
    out
}

#[test]
fn max_frame_and_max_set_roundtrip() {
    let set = max_set_984();
    assert_eq!(set.encoded_len().unwrap(), BEACON_MAX_SET_LEN);
    let (beacon, wire) = signed(set);
    assert_eq!(wire.len(), BEACON_MAX_FRAME_LEN);
    assert_eq!(beacon.frame_bytes, 1184);
    assert_eq!(wire[126..130], 1184u32.to_le_bytes());
    let tbs = beacon.encode_tbs().unwrap();
    assert_eq!(tbs.len(), BEACON_MAX_TBS_LEN);
    let decoded = MeshBeacon::decode_wire(&wire).unwrap();
    assert_eq!(decoded, beacon);
    assert!(decoded.verify(&pubkey()));
    assert_eq!(decoded.req_groups.len(), 68);
    assert_eq!(MeshBeacon::decode_tbs(&tbs).unwrap().req_groups.len(), 68);
}

#[test]
fn oversized_set_and_receive_bounds_rejected() {
    let mut ids = Vec::new();
    for high in 1..=53u64 {
        ids.push(high << 32);
    }
    let too_big = IdSet64::from_sorted_unique(&ids).unwrap();
    assert_eq!(too_big.encoded_len().unwrap(), 986);
    let beacon = base_beacon(too_big);
    assert_eq!(beacon.encode_tbs(), Err(WireError::Set));
    assert_eq!(beacon.encode_wire(), Err(WireError::Set));

    let (_, max_wire) = signed(max_set_984());
    assert_eq!(max_wire.len(), 1184);
    let mut over = max_wire.clone();
    over.push(0);
    assert_eq!(MeshBeacon::decode_wire(&over), Err(WireError::Length));
    assert_eq!(
        MeshBeacon::decode_wire(&vec![0u8; BEACON_MAX_FRAME_LEN + 1]),
        Err(WireError::Length)
    );
    assert_eq!(MeshBeacon::decode_wire(&vec![0u8; 231]), Err(WireError::Length));

    let (_, min_wire) = signed(IdSet64::new());
    assert_eq!(MeshBeacon::decode_wire(&min_wire[..231]), Err(WireError::Length));
    let mut extra = min_wire.clone();
    extra.push(0);
    assert_eq!(MeshBeacon::decode_wire(&extra), Err(WireError::Length));
    assert_eq!(MeshBeacon::decode_wire(&[]), Err(WireError::Length));
    assert_eq!(
        MeshBeacon::decode_wire(&min_wire[..BEACON_FIXED_LEN]),
        Err(WireError::Length)
    );
}

#[test]
fn malformed_and_noncanonical_sets_rejected() {
    let (_, wire) = signed(set(&[7, 8]));
    assert_eq!(wire.len(), 252);
    let set_off = BEACON_OFF_REQ_GROUPS;
    assert_eq!(&wire[set_off..set_off + 8], b"R9IDSET\0");

    let noncanonical_tie = mutate(&wire, |w| {
        w[set_off + 42] = 1;
        w[set_off + 48..set_off + 52].copy_from_slice(&[7, 0, 1, 0]);
    });
    assert_eq!(MeshBeacon::decode_wire(&noncanonical_tie), Err(WireError::Set));

    let bad_magic = mutate(&wire, |w| w[set_off] = b'X');
    assert_eq!(MeshBeacon::decode_wire(&bad_magic), Err(WireError::Set));

    let zero_set_len = mutate(&wire, |w| {
        w[set_off + 8..set_off + 16].copy_from_slice(&0u64.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&zero_set_len), Err(WireError::Set));

    let wrong_set_len = mutate(&wire, |w| {
        w[set_off + 8..set_off + 16].copy_from_slice(&53u64.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&wrong_set_len), Err(WireError::Set));

    let bad_kind = mutate(&wire, |w| w[set_off + 42] = 3);
    assert_eq!(MeshBeacon::decode_wire(&bad_kind), Err(WireError::Set));

    let bad_container_reserved = mutate(&wire, |w| w[set_off + 43] = 1);
    assert_eq!(MeshBeacon::decode_wire(&bad_container_reserved), Err(WireError::Set));

    let bad_payload_len = mutate(&wire, |w| {
        w[set_off + 46..set_off + 48].copy_from_slice(&6u16.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&bad_payload_len), Err(WireError::Set));

    let bad_bucket_count = mutate(&wire, |w| {
        w[set_off + 16..set_off + 24].copy_from_slice(&2u64.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&bad_bucket_count), Err(WireError::Set));

    let bad_cardinality = mutate(&wire, |w| {
        w[set_off + 24..set_off + 32].copy_from_slice(&3u64.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&bad_cardinality), Err(WireError::Set));

    let duplicate_bucket = {
        let (_, two) = signed(set(&[0, 1u64 << 32]));
        assert_eq!(two.len(), 268);
        mutate(&two, |w| {
            w[set_off + 50..set_off + 54].copy_from_slice(&0u32.to_le_bytes());
        })
    };
    assert_eq!(MeshBeacon::decode_wire(&duplicate_bucket), Err(WireError::Set));

    let trailing_in_set = {
        let mut out = wire.clone();
        let sig_at = out.len() - BEACON_SIG_LEN;
        out.insert(sig_at, 0);
        let new_len = out.len() as u32;
        out[BEACON_OFF_FRAME_BYTES..BEACON_OFF_RESERVED]
            .copy_from_slice(&new_len.to_le_bytes());
        out
    };
    assert_eq!(MeshBeacon::decode_wire(&trailing_in_set), Err(WireError::Set));

    let set_header_claims_max = {
        let (_, max_wire) = signed(max_set_984());
        mutate(&max_wire, |w| {
            w[BEACON_OFF_REQ_GROUPS + 8..BEACON_OFF_REQ_GROUPS + 16]
                .copy_from_slice(&1000u64.to_le_bytes());
        })
    };
    assert_eq!(MeshBeacon::decode_wire(&set_header_claims_max), Err(WireError::Set));
}

#[test]
fn frame_and_field_rejections() {
    let (_, wire) = signed(IdSet64::new());
    let (_, max_wire) = signed(max_set_984());

    let mut bad_magic = base_beacon(IdSet64::new());
    bad_magic.magic[0] ^= 1;
    assert_eq!(bad_magic.encode_tbs(), Err(WireError::Magic));
    assert_eq!(MeshBeacon::decode_wire(&mutate(&wire, |w| w[0] ^= 1)), Err(WireError::Magic));
    assert_eq!(
        MeshBeacon::decode_wire(&mutate(&max_wire, |w| w[7] ^= 1)),
        Err(WireError::Magic)
    );

    for family in [0u8, 1, 2, 3, 5, 7, 8, 10, 255] {
        let mut beacon = base_beacon(IdSet64::new());
        beacon.addr_family = family;
        assert_eq!(beacon.encode_tbs(), Err(WireError::Family));
        assert_eq!(
            MeshBeacon::decode_wire(&mutate(&wire, |w| w[107] = family)),
            Err(WireError::Family)
        );
    }
    for family in [4u8, 6, 9] {
        let mut beacon = base_beacon(IdSet64::new());
        beacon.addr_family = family;
        if family == 9 {
            beacon.port = 0;
        }
        let (_, wire) = {
            beacon.sign(&SEED).unwrap();
            let wire = beacon.encode_wire().unwrap();
            (beacon.clone(), wire)
        };
        let decoded = MeshBeacon::decode_wire(&wire).unwrap();
        assert_eq!(decoded.addr_family, family);
        assert!(decoded.verify(&pubkey()));
    }

    let bad_texts: &[&[u8]] = &[
        b"",
        b".",
        b"..",
        b"a/b",
        b"a b",
        b"a\x1f",
        b"\x80",
        b"gpu\0x",
    ];
    for bad in bad_texts {
        let mut raw = [0u8; 16];
        raw[..bad.len()].copy_from_slice(bad);
        let mut beacon = base_beacon(IdSet64::new());
        beacon.res_class = raw;
        assert_eq!(beacon.encode_tbs(), Err(WireError::Text), "class {bad:?}");
        let mut beacon = base_beacon(IdSet64::new());
        beacon.res_instance = raw;
        assert_eq!(beacon.encode_tbs(), Err(WireError::Text), "instance {bad:?}");
    }
    assert_eq!(
        MeshBeacon::decode_wire(&mutate(&wire, |w| w[50..66].fill(0))),
        Err(WireError::Text)
    );
    assert_eq!(
        MeshBeacon::decode_wire(&mutate(&wire, |w| {
            w[66..82].fill(0);
            w[66..69].copy_from_slice(b"a/b");
        })),
        Err(WireError::Text)
    );
    let long_class = {
        let mut beacon = base_beacon(IdSet64::new());
        beacon.res_class = *b"abcdefghijklmnop";
        beacon.res_instance = *b"ABCDEFGHIJKLMNOP";
        beacon.sign(&SEED).unwrap();
        let wire = beacon.encode_wire().unwrap();
        let decoded = MeshBeacon::decode_wire(&wire).unwrap();
        assert_eq!(decoded.class_text().unwrap(), "abcdefghijklmnop");
        assert_eq!(decoded.instance_text().unwrap(), "ABCDEFGHIJKLMNOP");
        wire
    };
    assert!(MeshBeacon::decode_wire(&long_class).unwrap().verify(&pubkey()));

    for i in 0..6 {
        let mut beacon = base_beacon(IdSet64::new());
        beacon.reserved[i] = 1;
        assert_eq!(beacon.encode_tbs(), Err(WireError::Reserved));
        let at = BEACON_OFF_RESERVED + i;
        assert_eq!(
            MeshBeacon::decode_wire(&mutate(&wire, |w| w[at] = 1)),
            Err(WireError::Reserved)
        );
    }

    let zero_cases: &[(usize, usize)] = &[
        (BEACON_OFF_NODE_ID, 16),
        (BEACON_OFF_DOMAIN, 16),
        (BEACON_OFF_ISSUER_ID, 16),
        (BEACON_OFF_SERIAL, 8),
    ];
    for &(offset, len) in zero_cases {
        let mut beacon = base_beacon(IdSet64::new());
        match offset {
            BEACON_OFF_NODE_ID => beacon.node_id = [0; 16],
            BEACON_OFF_DOMAIN => beacon.domain_hash = [0; 16],
            BEACON_OFF_ISSUER_ID => beacon.issuer_id = [0; 16],
            _ => beacon.serial = 0,
        }
        assert_eq!(beacon.encode_tbs(), Err(WireError::ZeroField));
        assert_eq!(
            MeshBeacon::decode_wire(&mutate(&wire, |w| w[offset..offset + len].fill(0))),
            Err(WireError::ZeroField)
        );
    }

    let mut max_serial = base_beacon(IdSet64::new());
    max_serial.serial = u64::MAX;
    max_serial.sign(&SEED).unwrap();
    let max_serial_wire = max_serial.encode_wire().unwrap();
    assert_eq!(max_serial_wire[98..106], u64::MAX.to_le_bytes());
    let decoded = MeshBeacon::decode_wire(&max_serial_wire).unwrap();
    assert_eq!(decoded.serial, u64::MAX);
    assert!(decoded.verify(&pubkey()));

    let mut wrong_frame_len = base_beacon(IdSet64::new());
    wrong_frame_len.frame_bytes = 233;
    assert_eq!(wrong_frame_len.encode_tbs(), Err(WireError::Length));
    assert_eq!(
        MeshBeacon::decode_wire(&mutate(&wire, |w| {
            w[126..130].copy_from_slice(&233u32.to_le_bytes());
        })),
        Err(WireError::Length)
    );
    assert_eq!(
        MeshBeacon::decode_wire(&mutate(&wire, |w| {
            w[126..130].copy_from_slice(&(232u32 + 64).to_le_bytes());
        })),
        Err(WireError::Length)
    );
}

fn accepted(frame: &[u8]) -> bool {
    matches!(MeshBeacon::decode_wire(frame), Ok(beacon) if beacon.verify(&pubkey()))
}

#[test]
fn every_bit_flip_rejected_min_ordinary_max() {
    for (name, required) in [
        ("min", IdSet64::new()),
        ("ordinary", ordinary_set()),
        ("max", max_set_984()),
    ] {
        let (_, wire) = signed(required);
        assert!(accepted(&wire), "{name} original must verify");
        for byte_index in 0..wire.len() {
            for bit in 0..8 {
                let mut tampered = wire.clone();
                tampered[byte_index] ^= 1 << bit;
                assert!(
                    !accepted(&tampered),
                    "{name} accepted flip at byte {byte_index} bit {bit}"
                );
            }
        }
    }
}

#[test]
fn old_format_rejections() {
    const OLD_MAGIC: &[u8; 6] = b"R9MSH1";
    const OLD_VERSION: u16 = 1;
    const OLD_TBS_LEN: usize = 144;
    const OLD_FRAME_LEN: usize = 208;
    const OLD_LABEL: &[u8] = b"r9 mesh beacon sig";

    let mut old_frame = vec![0u8; OLD_FRAME_LEN];
    old_frame[..6].copy_from_slice(OLD_MAGIC);
    old_frame[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
    assert_eq!(MeshBeacon::decode_wire(&old_frame), Err(WireError::Length));
    assert_eq!(MeshBeacon::decode_tbs(&old_frame[..OLD_TBS_LEN]), Err(WireError::Length));

    let (_, min_wire) = signed(IdSet64::new());
    let old_magic_in_canonical_len = mutate(&min_wire, |w| {
        w[..6].copy_from_slice(OLD_MAGIC);
        w[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&old_magic_in_canonical_len), Err(WireError::Magic));
    let version_in_magic = mutate(&min_wire, |w| {
        w[6..8].copy_from_slice(&OLD_VERSION.to_le_bytes());
    });
    assert_eq!(MeshBeacon::decode_wire(&version_in_magic), Err(WireError::Magic));

    let mut old_label_beacon = base_beacon(IdSet64::new());
    let tbs = old_label_beacon.encode_tbs().unwrap();
    old_label_beacon.signature = DalekEd25519.try_sign(&SEED, OLD_LABEL, &tbs).unwrap();
    let old_label_wire = old_label_beacon.encode_wire().unwrap();
    let decoded = MeshBeacon::decode_wire(&old_label_wire).unwrap();
    assert!(!decoded.verify(&pubkey()));
    assert!(!old_label_beacon.verify(&pubkey()));

    let canonical_sig = DalekEd25519.try_sign(&SEED, BEACON_SIGN_LABEL, &tbs).unwrap();
    assert_ne!(canonical_sig, old_label_beacon.signature);
    old_label_beacon.signature = canonical_sig;
    assert!(old_label_beacon.verify(&pubkey()));
}

#[test]
fn full_width_subset_admission() {
    let full = ordinary_set();
    assert!(groups_admit(&IdSet64::new(), &IdSet64::new()));
    assert!(groups_admit(&IdSet64::new(), &full));

    let ids = [0u64, 63, 64, 8192, (1u64 << 32) + 1, (1u64 << 53) + 1, u64::MAX];
    for &id in &ids {
        let required = set(&[id]);
        assert!(groups_admit(&required, &full), "id {id} missing from full");
        let without: Vec<u64> = ids.iter().copied().filter(|&x| x != id).collect();
        assert!(!groups_admit(&required, &set(&without)), "id {id} must be required");
    }

    let partial = set(&[0, (1u64 << 32) + 1, u64::MAX]);
    let granted = set(&[0, 63, 64, 8192, (1u64 << 53) + 1]);
    assert!(!groups_admit(&partial, &granted));

    let small = set(&[64, u64::MAX]);
    let superset = set(&[0, 64, 8192, (1u64 << 53) + 1, u64::MAX]);
    assert!(groups_admit(&small, &superset));
    assert!(!groups_admit(&superset, &small));
    assert!(!groups_admit(&superset, &partial));

    assert!(!groups_admit(&set(&[8192 + (1u64 << 32)]), &set(&[8192])));
    assert!(!groups_admit(&set(&[1]), &set(&[(1u64 << 32) + 1])));
    assert!(!groups_admit(&set(&[(1u64 << 53) + 1]), &set(&[1])));
    assert!(!groups_admit(&set(&[u64::MAX - 1]), &set(&[u64::MAX])));
    assert!(!groups_admit(&set(&[0]), &set(&[1u64 << 32])));

    let mut large_ids = vec![0u64];
    for high in 1..=52u64 {
        large_ids.push(high << 32);
    }
    let large_granted = set(&large_ids);
    assert!(large_granted.encoded_len().unwrap() > BEACON_MAX_SET_LEN);
    let required = set(&[0, 52u64 << 32]);
    assert!(groups_admit(&required, &large_granted));

    let beacon_required = set(&[0, 8192, u64::MAX]);
    let mut beacon = base_beacon(beacon_required);
    beacon.sign(&SEED).unwrap();
    assert!(beacon.admits(&full));
    assert!(!beacon.admits(&set(&[0, 8192])));
    assert!(!beacon.admits(&IdSet64::new()));
}

fn pop_fixture() -> (BeaconKeyPop, [u8; 32], [u8; 32]) {
    let static_seed = [0x11; 32];
    let static_pub = X25519.pubkey_from_secret(&static_seed);
    let beacon_seed = [0x22; 32];
    let beacon_pub = DalekEd25519.pubkey_from_seed(&beacon_seed);
    let pop = BeaconKeyPop {
        domain: [0x5b; 16],
        node_id: node_id_from_pubkey(&static_pub),
        static_x25519_pub: static_pub,
        beacon_ed25519_pub: beacon_pub,
        issuer_id: [0x7c; 16],
        issuer_kid: 0x1234,
        challenge_nonce: [0x33; 32],
    };
    (pop, beacon_seed, static_seed)
}

#[test]
fn pop_layout_sign_verify_and_rejections() {
    let (pop, beacon_seed, static_seed) = pop_fixture();
    let tbs = pop.encode_tbs().unwrap();
    assert_eq!(tbs.len(), BEACON_POP_TBS_LEN);
    assert_eq!(&tbs[0..16], &pop.domain);
    assert_eq!(&tbs[16..32], &pop.node_id);
    assert_eq!(&tbs[32..64], &pop.static_x25519_pub);
    assert_eq!(&tbs[64..96], &pop.beacon_ed25519_pub);
    assert_eq!(&tbs[96..112], &pop.issuer_id);
    assert_eq!(&tbs[112..114], &0x1234u16.to_le_bytes());
    assert_eq!(&tbs[114..116], &[0u8; 2]);
    assert_eq!(&tbs[116..148], &pop.challenge_nonce);
    assert_eq!(BeaconKeyPop::decode_tbs(&tbs).unwrap(), pop);

    let sig = pop.sign(&beacon_seed).unwrap();
    assert_eq!(sig, DalekEd25519.try_sign(&beacon_seed, BEACON_KEY_POP_LABEL, &tbs).unwrap());
    assert!(pop.verify(&sig));

    assert_eq!(BeaconKeyPop::decode_tbs(&tbs[..147]), Err(WireError::Length));
    let mut longer = tbs.to_vec();
    longer.push(0);
    assert_eq!(BeaconKeyPop::decode_tbs(&longer), Err(WireError::Length));
    let mut bad_reserved = tbs;
    bad_reserved[114] = 1;
    assert_eq!(BeaconKeyPop::decode_tbs(&bad_reserved), Err(WireError::Reserved));
    let reserved_sig = DalekEd25519.try_sign(&beacon_seed, BEACON_KEY_POP_LABEL, &bad_reserved).unwrap();
    // The structured helper always emits zero reserved bytes.
    assert!(!pop.verify(&reserved_sig));

    let mut bad_sig = sig;
    bad_sig[0] ^= 1;
    assert!(!pop.verify(&bad_sig));
    assert!(!pop.verify(&[0u8; 64]));

    let old_label_sig = DalekEd25519
        .try_sign(&beacon_seed, b"r9 mesh beacon key pop", &tbs)
        .unwrap();
    assert!(!pop.verify(&old_label_sig));
    let beacon_label_sig =
        DalekEd25519.try_sign(&beacon_seed, b"r9 mesh beacon sig\0", &tbs).unwrap();
    assert!(!pop.verify(&beacon_label_sig));

    let static_seed_sig = DalekEd25519.try_sign(&static_seed, BEACON_KEY_POP_LABEL, &tbs).unwrap();
    assert!(!pop.verify(&static_seed_sig));
    let unrelated_seed = [0x99; 32];
    let unrelated_sig =
        DalekEd25519.try_sign(&unrelated_seed, BEACON_KEY_POP_LABEL, &tbs).unwrap();
    assert!(!pop.verify(&unrelated_sig));

    let mut changed = pop;
    changed.domain = [0x5c; 16];
    assert!(!changed.verify(&sig));
    changed = pop;
    changed.issuer_id = [0x7d; 16];
    assert!(!changed.verify(&sig));
    changed = pop;
    changed.issuer_kid ^= 1;
    assert!(!changed.verify(&sig));
    changed = pop;
    changed.challenge_nonce[31] ^= 1;
    assert!(!changed.verify(&sig));

    let alt_static_pub = X25519.pubkey_from_secret(&[0x44; 32]);
    let alt_node = node_id_from_pubkey(&alt_static_pub);
    changed = pop;
    changed.static_x25519_pub = alt_static_pub;
    assert_eq!(changed.encode_tbs(), Err(WireError::InvalidField));
    assert!(!changed.verify(&sig));
    changed = pop;
    changed.node_id = alt_node;
    assert_eq!(changed.encode_tbs(), Err(WireError::InvalidField));
    assert!(!changed.verify(&sig));
    changed = pop;
    changed.static_x25519_pub = alt_static_pub;
    changed.node_id = alt_node;
    assert!(!changed.verify(&sig));

    let alt_beacon_seed = [0x55; 32];
    let alt_beacon_pub = DalekEd25519.pubkey_from_seed(&alt_beacon_seed);
    changed = pop;
    changed.beacon_ed25519_pub = alt_beacon_pub;
    assert!(!changed.verify(&sig));
    let alt_sig = changed.sign(&alt_beacon_seed).unwrap();
    assert!(changed.verify(&alt_sig));
    assert!(!pop.verify(&alt_sig));

    let mut zero_probes = Vec::new();
    let mut probe = pop;
    probe.domain = [0; 16];
    zero_probes.push(probe);
    probe = pop;
    probe.node_id = [0; 16];
    zero_probes.push(probe);
    probe = pop;
    probe.static_x25519_pub = [0; 32];
    zero_probes.push(probe);
    probe = pop;
    probe.issuer_id = [0; 16];
    zero_probes.push(probe);
    probe = pop;
    probe.issuer_kid = 0;
    zero_probes.push(probe);
    probe = pop;
    probe.beacon_ed25519_pub = [0; 32];
    zero_probes.push(probe);
    for probe in zero_probes {
        assert_eq!(probe.encode_tbs(), Err(WireError::ZeroField));
        assert!(!probe.verify(&sig));
    }
}
