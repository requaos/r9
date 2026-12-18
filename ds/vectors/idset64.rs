//! Host-only R9IDSET1 known answers. No dependency on the production set or codec.

pub struct Vector {
    pub name: &'static str,
    pub ids: Vec<u64>,
    pub wire: Vec<u8>,
}

fn hex(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for part in text.split_ascii_whitespace() {
        assert_eq!(part.len() % 2, 0);
        for i in (0..part.len()).step_by(2) {
            out.push(u8::from_str_radix(&part[i..i + 2], 16).unwrap());
        }
    }
    out
}

fn case(name: &'static str, ids: Vec<u64>, fields: &str) -> Vector {
    let mut wire = b"R9IDSET1".to_vec();
    wire.extend(hex(fields));
    Vector { name, ids, wire }
}

pub fn vectors() -> Vec<Vector> {
    let mut cases = vec![
        case("empty", vec![], "2000000000000000 0000000000000000 0000000000000000"),
        case(
            "zero",
            vec![0],
            "3200000000000000 0100000000000000 0100000000000000
             00000000 01000000 0000 00 00 0000 0200 0000",
        ),
        case(
            "max",
            vec![u64::MAX],
            "3200000000000000 0100000000000000 0100000000000000
             ffffffff 01000000 ffff 00 00 0000 0200 ffff",
        ),
        case(
            "groups",
            vec![0, 63, 64, 8192, 0x1_0000_0001],
            "4a00000000000000 0200000000000000 0500000000000000
             00000000 01000000 0000 00 00 0300 0800 0000 3f00 4000 0020
             01000000 01000000 0000 00 00 0000 0200 0100",
        ),
        case(
            "array-run",
            vec![7, 8],
            "3400000000000000 0100000000000000 0200000000000000
             00000000 01000000 0000 00 00 0100 0400 0700 0800",
        ),
        case(
            "whole",
            (u64::MAX - 65535..=u64::MAX).collect(),
            "3400000000000000 0100000000000000 0000010000000000
             ffffffff 01000000 ffff 01 00 ffff 0400 0000 ffff",
        ),
        case(
            "boundaries",
            vec![65535, 65536, 0xffff_ffff, 1 << 32, (1 << 53) + 1, u64::MAX],
            "7c00000000000000 0400000000000000 0600000000000000
             00000000 03000000 0000 00 00 0000 0200 ffff 0100 00 00 0000 0200 0000 ffff 00 00 0000 0200 ffff
             01000000 01000000 0000 00 00 0000 0200 0000
             00002000 01000000 0000 00 00 0000 0200 0100
             ffffffff 01000000 ffff 00 00 0000 0200 ffff",
        ),
    ];

    // Spell out the four 8 KiB payloads as sequences, without running a container selector.
    let mut array = case(
        "array-bitmap",
        (0..8192).step_by(2).collect(),
        "3020000000000000 0100000000000000 0010000000000000 00000000 01000000 0000 00 00 ff0f 0020",
    );
    let mut run = case(
        "run-bitmap",
        (0..8192).filter(|id| id % 4 != 3).collect(),
        "3020000000000000 0100000000000000 0018000000000000 00000000 01000000 0000 01 00 ff17 0020",
    );
    let mut triple = case(
        "triple",
        (0..8192).filter(|id| id % 4 < 2).collect(),
        "3020000000000000 0100000000000000 0010000000000000 00000000 01000000 0000 00 00 ff0f 0020",
    );
    for i in (0u16..8192).step_by(4) {
        array.wire.extend(i.to_le_bytes());
        array.wire.extend((i + 2).to_le_bytes());
        run.wire.extend(i.to_le_bytes());
        run.wire.extend(2u16.to_le_bytes());
        triple.wire.extend(i.to_le_bytes());
        triple.wire.extend((i + 1).to_le_bytes());
    }
    let mut bitmap = case(
        "bitmap",
        (0..65536).step_by(2).collect(),
        "3020000000000000 0100000000000000 0080000000000000 00000000 01000000 0000 02 00 ff7f 0020",
    );
    bitmap.wire.extend([0x55; 8192]);
    cases.extend([array, run, triple, bitmap]);
    cases
}
