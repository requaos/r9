//! IS-0 group commitments over the shared ds/ wire fixtures.

#[path = "../../ds/vectors/idset64.rs"]
mod idset64;

use crypto::mac::Blake3;

const DOMAIN: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

#[rustfmt::skip]
const ANSWERS: &[(&str, &str)] = &[
    ("empty",        "8c310ee99adc2275a4c29f7c29df1767a18470705e3da6f8bddb96d1429fc851"),
    ("zero",         "9ebfae01862129bc7197abab0643c1ecda0fdb6d7d14030d7224001236a96b7d"),
    ("max",          "97614bfa50890c759c549c7f7a8d574f164012ba8b3d5ac23bdd9ad1c7b0be41"),
    ("groups",       "692b2999da51ee7ad83e4a2858730cbe56c424f77efe8f80eb7c21515ba0d7ff"),
    ("array-run",    "9334677c22a1d8de0cb6556fecb6ff3bdda00ed613460e0f73d45d9a7a0770c0"),
    ("whole",        "e99fecd90921114a51f11078f4ab475ced59f6a9de972fb4cfab5e252a7bcd56"),
    ("boundaries",   "c29f1b605b4b006ddd49f66daf73b12a8476e8495ca0096aa7c66638ffe414aa"),
    ("array-bitmap", "3571d7b0a992a5b171322760575bc3836640226a7998b07e1af1379f36500dea"),
    ("run-bitmap",   "5265c6252d48d2cd25acef1de09226005c9e612539574e2eecdb1eea2106efab"),
    ("triple",       "99f40fc0dae030b03717df2900b7cdad3d5755fd40c15de04d32d6caa6d135b7"),
    ("bitmap",       "180fcd8d3ccd2b087b157f1840e84bf16cf5f4e8283771befe48cb8abd80fffb"),
];

#[test]
fn canonical_group_commitments() {
    let cases = idset64::vectors();
    assert_eq!(cases.len(), ANSWERS.len());
    for (case, &(name, expected)) in cases.iter().zip(ANSWERS) {
        assert_eq!(case.name, name);
        assert_eq!(case.wire[8..16], (case.wire.len() as u64).to_le_bytes(), "{name}");
        assert_eq!(case.wire[24..32], (case.ids.len() as u64).to_le_bytes(), "{name}");
        let mut hash = Blake3::new();
        hash.update(b"r9 mesh groups\0");
        hash.update(&DOMAIN);
        hash.update(&case.wire);
        let digest = hash.finalize();
        for (i, byte) in digest.iter().enumerate() {
            let want = u8::from_str_radix(&expected[2 * i..2 * i + 2], 16).unwrap();
            assert_eq!(*byte, want, "{name} byte {i}");
        }
    }
}
