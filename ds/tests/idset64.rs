use ds::idset64::{Error, IdSet64, Limits, WIRE_MAGIC};
use roaring::RoaringTreemap;
use std::collections::BTreeSet;

#[path = "../vectors/idset64.rs"]
mod fixtures;

const GROUP: Limits =
    Limits { bytes: 65536, buckets: 2048, containers: 4096, members: 1 << 20, charge: 704 << 10 };

fn encode(set: &IdSet64) -> Vec<u8> {
    let size = set.encoded_len().unwrap();
    let mut out = vec![0xa5; size];
    assert_eq!(set.encode_into(&mut out).unwrap(), size);
    out
}

#[test]
fn every_pinned_encoding_survives_bulk_reverse_and_decode() {
    for case in fixtures::vectors() {
        let bulk = IdSet64::from_sorted_unique(&case.ids).unwrap();
        assert_eq!(encode(&bulk), case.wire, "{} bulk", case.name);
        let mut reverse = IdSet64::new();
        for &id in case.ids.iter().rev() {
            assert!(reverse.insert(id));
            assert!(!reverse.insert(id));
        }
        assert_eq!(encode(&reverse), case.wire, "{} reverse", case.name);
        let restored = IdSet64::decode_exact(&case.wire, GROUP).unwrap();
        assert_eq!(restored.len(), case.ids.len() as u128);
        assert!(restored.iter().eq(case.ids), "{} members", case.name);
        assert_eq!(encode(&restored), case.wire, "{} round trip", case.name);
        let mut short = vec![0xa5; case.wire.len() - 1];
        assert_eq!(restored.encode_into(&mut short), Err(Error::OutputTooSmall));
        assert!(short.iter().all(|&b| b == 0xa5));
        for n in [0, 7, 8, 16, 24, 31, 32, 40, 48, case.wire.len() - 1] {
            if n < case.wire.len() {
                assert!(IdSet64::decode_exact(&case.wire[..n], GROUP).is_err());
            }
        }
        let mut trailing = case.wire;
        trailing.push(0);
        assert!(IdSet64::decode_exact(&trailing, GROUP).is_err());
    }
}

#[test]
fn legacy_magic_is_rejected() {
    assert_eq!(WIRE_MAGIC, b"R9IDSET\0");
    assert_ne!(WIRE_MAGIC, b"R9IDSET1");
    for case in fixtures::vectors() {
        let mut legacy = case.wire;
        legacy[..8].copy_from_slice(b"R9IDSET1");
        assert_eq!(
            IdSet64::decode_exact(&legacy, GROUP).err(),
            Some(Error::Unsupported),
            "{}",
            case.name
        );
    }
}

#[test]
fn canonicality_includes_ordering_run_maximality_and_cost_ties() {
    let cases = fixtures::vectors();
    let bytes = |name: &str| cases.iter().find(|v| v.name == name).unwrap().wire.clone();
    let reject =
        |buf: Vec<u8>| assert_eq!(IdSet64::decode_exact(&buf, GROUP).err(), Some(Error::Invalid));
    for (name, index, value) in [
        ("zero", 42, 3),
        ("zero", 43, 1),
        ("zero", 24, 2),
        ("groups", 56, 0),
        ("groups", 50, 0),
        ("boundaries", 50, 0),
        ("whole", 48, 1),
        ("bitmap", 48, 0x54),
    ] {
        let mut buf = bytes(name);
        buf[index] = value;
        reject(buf);
    }
    let mut run = bytes("array-run");
    run[42] = 1;
    run[48..].copy_from_slice(&[7, 0, 1, 0]);
    reject(run);
    let mut adjacent = bytes("whole");
    adjacent[8] = 56;
    adjacent[46] = 8;
    adjacent.truncate(48);
    adjacent.extend([0, 0, 255, 127, 0, 128, 255, 127]);
    reject(adjacent);
    let mut bitmap = bytes("triple");
    bitmap[42] = 2;
    bitmap[48..1072].fill(0x33);
    bitmap[1072..].fill(0);
    reject(bitmap);
    for ids in [&[1, 1], &[2, 1], &[1 << 32, 0]] {
        assert!(IdSet64::from_sorted_unique(ids).is_err());
    }
}

#[test]
fn all_limits_are_inclusive_and_independent() {
    let frame = fixtures::vectors().into_iter().find(|v| v.name == "groups").unwrap().wire;
    let exact = Limits { bytes: 74, buckets: 2, containers: 2, members: 5, charge: 458 };
    assert!(IdSet64::decode_exact(&frame, exact).is_ok());
    for limits in [
        Limits { bytes: 73, ..exact },
        Limits { buckets: 1, ..exact },
        Limits { containers: 1, ..exact },
        Limits { members: 4, ..exact },
        Limits { charge: 457, ..exact },
    ] {
        assert_eq!(IdSet64::decode_exact(&frame, limits).err(), Some(Error::Limit));
    }
}

#[test]
fn full_low_universe_uses_runs_without_expansion() {
    let mut buf = WIRE_MAGIC.to_vec();
    let size = 40 + 65536 * 12;
    buf.extend((size as u64).to_le_bytes());
    buf.extend(1u64.to_le_bytes());
    buf.extend((1u64 << 32).to_le_bytes());
    buf.extend(u32::MAX.to_le_bytes());
    buf.extend(65536u32.to_le_bytes());
    for k in 0..=u16::MAX {
        buf.extend(k.to_le_bytes());
        buf.extend([1, 0, 255, 255, 4, 0, 0, 0, 255, 255]);
    }
    let set = IdSet64::decode_exact(
        &buf,
        Limits { bytes: size, buckets: 1, containers: 65536, members: 1 << 32, charge: 10 << 20 },
    )
    .unwrap();
    assert_eq!(set.len(), 1 << 32);
    assert!(set.contains(u64::MAX));
    assert!(set.contains(0xffff_ffff_0000_0000));
    assert!(!set.contains(u32::MAX.into()));
    assert_eq!(encode(&set), buf);
    assert_eq!(encode(&set.intersection(&set)), buf);
    assert!(set.difference(&set).is_empty());
    let holes = IdSet64::from_sorted_unique(&[u64::MAX - 65535, u64::MAX - 1, u64::MAX]).unwrap();
    let cut = set.difference(&holes);
    assert_eq!(cut.len(), (1u128 << 32) - 3);
    assert!(cut.intersection(&holes).is_empty());
    assert_eq!(encode(&cut.union(&holes)), buf);
    assert_eq!(encode(&holes.intersection(&set)), encode(&holes));
}

#[test]
fn membership_and_algebra_match_both_oracles() {
    let mut seed = 42u64;
    let mut build = |offset: u64| {
        let mut set = IdSet64::new();
        let mut tree = BTreeSet::new();
        let mut roaring = RoaringTreemap::new();
        for i in 0..16000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let id = match i % 4 {
                0 => seed,
                1 => (seed >> 32) % 500,
                2 => (1 << 63) | ((seed >> 32) % 300),
                _ => u64::MAX - (i + offset),
            };
            if seed >> 60 == 0 {
                assert_eq!(set.remove(id), tree.remove(&id));
                roaring.remove(id);
            } else {
                assert_eq!(set.insert(id), tree.insert(id));
                roaring.insert(id);
            }
            assert_eq!(set.contains(id), tree.contains(&id));
        }
        (set, tree, roaring)
    };
    let (a, t, x) = build(0);
    let (b, u, y) = build(100);
    for (actual, expected, oracle) in [
        (a.union(&b), &t | &u, &x | &y),
        (a.intersection(&b), &t & &u, &x & &y),
        (a.difference(&b), &t - &u, &x - &y),
    ] {
        assert!(actual.iter().eq(expected.iter().copied()));
        assert!(actual.iter().eq(oracle.iter()));
        let bulk = IdSet64::from_sorted_unique(&expected.into_iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(encode(&actual), encode(&bulk));
    }
}

#[test]
fn issuer_frames_share_one_budget_and_failure_is_atomic() {
    let frame = encode(&IdSet64::from_sorted_unique(&[1, 2, 3]).unwrap());
    let mut limits = Limits { bytes: 104, buckets: 2, containers: 2, members: 6, charge: 488 };
    IdSet64::decode_charged(&frame, &mut limits).unwrap();
    let after_first = limits;
    assert_eq!(limits, Limits { bytes: 52, buckets: 1, containers: 1, members: 3, charge: 244 });
    let mut bad = frame.clone();
    bad[50] = 1;
    assert_eq!(IdSet64::decode_charged(&bad, &mut limits).err(), Some(Error::Invalid));
    assert_eq!(limits, after_first);
    IdSet64::decode_charged(&frame, &mut limits).unwrap();
    assert_eq!(IdSet64::decode_charged(&frame, &mut limits).err(), Some(Error::Limit));
}

#[test]
fn removing_after_promotion_and_splitting_a_run_preserve_canonical_bytes() {
    let ids = [0, 1, 2, 3, 4, 63, 64, 65, 65536, u64::MAX];
    let mut set = IdSet64::from_sorted_unique(&ids).unwrap();
    for id in [2, 3, 4, 65536, 1, 64, u64::MAX] {
        assert!(set.remove(id));
        assert!(!set.remove(id));
    }
    assert_eq!(encode(&set), encode(&IdSet64::from_sorted_unique(&[0, 63, 65]).unwrap()));
    for id in [0, 63, 65] {
        assert!(set.remove(id));
    }
    assert!(set.is_empty());
    assert_eq!(encode(&set), encode(&IdSet64::new()));
}
