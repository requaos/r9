//! IS-0 group commitments over the shared ds/ wire fixtures.

#[path = "../../ds/vectors/idset64.rs"]
mod idset64;

use crypto::mac::Blake3;

const DOMAIN: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

#[rustfmt::skip]
const ANSWERS: &[(&str, &str)] = &[
    ("empty",        "887e1bbaf1e2d65bd1799d0b4678321f72396e8854eed6eb0c7614ba3a524670"),
    ("zero",         "f26f24c2d1efb201bb4508118e10103fd12dc07c1f529a1b58aaaef333c3d585"),
    ("max",          "733c6b879010b3b5e8304364aa071dabbf0cc479d4f3280c32c7d2f66e2b657e"),
    ("groups",       "14cd5a8b9adc22e4e1206e150fa5dc834a4add9e4667dc1355b83b960a73a79d"),
    ("array-run",    "94b005960c432fbb4dc121207aac2d74ab73cc642286c6b51ea6b8db61e731fb"),
    ("whole",        "9691d6c81f2988e8c81517d54a110d026bce30656e0dc7ef3179a4b407188f5e"),
    ("boundaries",   "8e8a0f8df9f021830715796e26c69167f09de7596097159aed387991a867783f"),
    ("array-bitmap", "f653b3dad57da884a8ebb4259bcbaced3b31f524e3c44637da8b79ac84fa9752"),
    ("run-bitmap",   "d343ee1f97e9b1aab304504db5d78b3958edec95523f60fec7ab209779488d65"),
    ("triple",       "e8e2b07f2bad5b7890e3233a600529f3a275aa6fd3297d77659b135281931d43"),
    ("bitmap",       "c030d56fae2af712b52885ffc956a94b561ddc045de496ea2d2c6a2638c2177d"),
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
