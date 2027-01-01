//! The TLV pin: the seven `ExtMask` records, every mask combination and the
//! zero-allocation parse (WIRE-02; D-11, D-12, D-27; P1).
//!
//! Every expected wire byte is written by hand from the P1 record format,
//! independently of the encoder under test.  A counting global allocator
//! proves `parse` borrows the area and allocates nothing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use port::chan::tlv::{
    self, Exts, QidVolatility, LEN_CAP_TOKEN, LEN_DEADLINE, LEN_OBINARY, LEN_QID_VOLATILITY,
    LEN_STATELESS_CAP, LEN_STREAM_PRIO, TLV_HEADER_LEN,
};
use port::chan::{
    EXT_BULK_LAYOUT, EXT_CAP_TOKEN, EXT_DEADLINE, EXT_OBINARY, EXT_PAGE_MANIFEST,
    EXT_QID_VOLATILITY, EXT_STATELESS_CAP, EXT_STREAM_PRIO,
};

// The userland r9-9p TLV codec mirrors the port extension rules; reuse it to
// pin the bit-9 manifest layout while the port core parser lands.
#[allow(dead_code)]
mod fcall {
    pub const EXT_HEADER_LEN: usize = 28;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct VolatilityClass(u8);

    impl VolatilityClass {
        pub fn from_byte(byte: u8) -> Option<VolatilityClass> {
            match byte {
                0x20 | 0x40 | 0x80 => Some(VolatilityClass(byte)),
                _ => None,
            }
        }

        pub fn as_byte(self) -> u8 {
            self.0
        }
    }
}

#[allow(dead_code)]
#[path = "../../sys/src/libstd_r9/examples/r9-9p/src/tlv.rs"]
mod r9_tlv;

// ---------------------------------------------------------------------------
// A counting global allocator: per-thread, so parallel tests cannot pollute
// the count.  `parse` must leave the count unchanged (WIRE-02, zero-copy).
// ---------------------------------------------------------------------------

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn bump() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

fn allocations() -> usize {
    ALLOCATIONS.try_with(Cell::get).unwrap_or(0)
}

struct CountingAllocator;

// SAFETY: every method forwards to `System`, the allocator this wrapper
// replaces, with the same layout and pointer contract; the counter is a
// thread-local `Cell`, which never allocates.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: `layout` is forwarded unchanged to `System::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr`/`layout` are the pair `alloc` returned to us.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        // SAFETY: `ptr`/`layout` come from this allocator and `new_size` is
        // forwarded unchanged to `System::realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: `layout` is forwarded unchanged to `System::alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

// ---------------------------------------------------------------------------
// Hand-written record vectors (P1).  Each is a distinct record with the value
// bytes spelled out, so a swapped field cannot pass.
// ---------------------------------------------------------------------------

/// `EXT_DEADLINE`: type 0, value 0x0102030405060708 little-endian, padded to 16.
const DEADLINE_RECORD: [u8; 16] = [
    0x00, 0x00, 0x08, 0x00, // type 0, reserved 0, len 8 LE
    0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, // value = 0x0102030405060708
    0x00, 0x00, 0x00, 0x00, // padding to 16
];

/// `EXT_CAP_TOKEN`: type 1, 32 value bytes 0x00..=0x1f, padded to 40.
const CAP_TOKEN_RECORD: [u8; 40] = [
    0x01, 0x00, 0x20, 0x00, // type 1, reserved 0, len 32 LE
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, // value 0x00..=0x07
    0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, // value 0x08..=0x0f
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, // value 0x10..=0x17
    0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f, // value 0x18..=0x1f
    0x00, 0x00, 0x00, 0x00, // padding to 40
];

/// `EXT_QID_VOLATILITY`: type 2, class 0x40, lease gen 0x0102030405060708,
/// mode 2, padded to 16.
const QID_VOLATILITY_RECORD: [u8; 16] = [
    0x02, 0x00, 0x0a, 0x00, // type 2, reserved 0, len 10 LE
    0x40, // class = QTLEASED
    0x08, 0x07, 0x06, 0x05, 0x04, 0x03, 0x02, 0x01, // lease_gen = 0x0102030405060708
    0x02, // granted_mode = exclusive write
    0x00, 0x00, // padding to 16
];

/// `EXT_STREAM_PRIO`: type 3, value 0x80001234 (tier 2, credit 0x1234).
const STREAM_PRIO_RECORD: [u8; 8] = [
    0x03, 0x00, 0x04, 0x00, // type 3, reserved 0, len 4 LE
    0x34, 0x12, 0x00, 0x80, // value = 0x80001234
];

/// `EXT_OBINARY`: type 4, zero-length value, padded to 8.
const OBINARY_RECORD: [u8; 8] = [
    0x04, 0x00, 0x00, 0x00, // type 4, reserved 0, len 0 LE
    0x00, 0x00, 0x00, 0x00, // padding to 8
];

/// `EXT_STATELESS_CAP`: type 5, 36 value bytes 0xa0..=0xc3, padded to 40.
const STATELESS_CAP_RECORD: [u8; 40] = [
    0x05, 0x00, 0x24, 0x00, // type 5, reserved 0, len 36 LE
    0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, // value 0xa0..=0xa7
    0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae, 0xaf, // value 0xa8..=0xaf
    0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, // value 0xb0..=0xb7
    0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, // value 0xb8..=0xbf
    0xc0, 0xc1, 0xc2, 0xc3, // value 0xc0..=0xc3
];

/// The 32-byte capability value in [`CAP_TOKEN_RECORD`].
const CAP_TOKEN_VALUE: [u8; 32] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
    0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
    0x1e, 0x1f,
];

/// The 36-byte capability value in [`STATELESS_CAP_RECORD`].
const STATELESS_CAP_VALUE: [u8; 36] = [
    0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xab, 0xac, 0xad, 0xae,
    0xaf, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xbb, 0xbc, 0xbd,
    0xbe, 0xbf, 0xc0, 0xc1, 0xc2, 0xc3,
];

/// Build one record from a type index and value, exactly as P1 lays it out.
/// Used only to compose the multi-record areas; the single records above pin
/// the literal bytes.
fn build_record(type_index: u8, value: &[u8]) -> Vec<u8> {
    let mut out = vec![type_index, 0x00];
    out.extend_from_slice(&(value.len() as u16).to_le_bytes());
    out.extend_from_slice(value);
    let padded = (TLV_HEADER_LEN + value.len()).next_multiple_of(8);
    out.resize(padded, 0x00);
    out
}

#[test]
fn aead_tlv_each_extension_roundtrips() {
    // EXT_DEADLINE.
    let exts = tlv::parse(EXT_DEADLINE, &DEADLINE_RECORD).expect("deadline record parses");
    assert_eq!(exts.deadline, Some(0x0102_0304_0506_0708), "deadline decodes little-endian");
    let mut out = Vec::new();
    tlv::encode(&exts, &mut out);
    assert_eq!(out.as_slice(), DEADLINE_RECORD, "deadline re-encodes to its hand-written bytes");
    assert_eq!(out.len(), 16, "the deadline record is 16 padded bytes");

    // EXT_CAP_TOKEN (32-byte value, borrowed in place).
    let exts = tlv::parse(EXT_CAP_TOKEN, &CAP_TOKEN_RECORD).expect("cap token record parses");
    assert_eq!(exts.cap_token, Some(&CAP_TOKEN_VALUE), "the 32-byte token decodes");
    assert_eq!(
        exts.cap_token.unwrap().as_ptr(),
        CAP_TOKEN_RECORD[TLV_HEADER_LEN..].as_ptr(),
        "the token is borrowed from the parsed area, not copied"
    );
    let mut out = Vec::new();
    tlv::encode(&exts, &mut out);
    assert_eq!(out.as_slice(), CAP_TOKEN_RECORD, "cap token re-encodes to its hand-written bytes");
    assert_eq!(out.len(), 40, "the cap token record is 40 padded bytes");

    // EXT_QID_VOLATILITY.
    let exts =
        tlv::parse(EXT_QID_VOLATILITY, &QID_VOLATILITY_RECORD).expect("volatility record parses");
    assert_eq!(
        exts.qid_volatility,
        Some(QidVolatility {
            class: 0x40,
            lease_gen: 0x0102_0304_0506_0708,
            granted_mode: 2,
        }),
        "the volatility class record decodes"
    );
    let mut out = Vec::new();
    tlv::encode(&exts, &mut out);
    assert_eq!(
        out.as_slice(),
        QID_VOLATILITY_RECORD,
        "volatility re-encodes to its hand-written bytes"
    );
    assert_eq!(out.len(), 16, "the volatility record is 16 padded bytes");

    // EXT_STREAM_PRIO.
    let exts = tlv::parse(EXT_STREAM_PRIO, &STREAM_PRIO_RECORD).expect("stream prio record parses");
    assert_eq!(exts.stream_prio, Some(0x8000_1234), "the stream priority decodes");
    let mut out = Vec::new();
    tlv::encode(&exts, &mut out);
    assert_eq!(
        out.as_slice(),
        STREAM_PRIO_RECORD,
        "stream priority re-encodes to its hand-written bytes"
    );
    assert_eq!(out.len(), 8, "the stream priority record is 8 bytes");

    // EXT_OBINARY: zero-length value, still an 8-byte record.
    let exts = tlv::parse(EXT_OBINARY, &OBINARY_RECORD).expect("obinary record parses");
    assert!(exts.obinary, "the obinary marker decodes");
    let mut out = Vec::new();
    tlv::encode(&exts, &mut out);
    assert_eq!(out.as_slice(), OBINARY_RECORD, "obinary re-encodes to its hand-written bytes");
    assert_eq!(out.len(), 8, "the zero-length obinary record is still 8 bytes");

    // EXT_STATELESS_CAP (36-byte value, borrowed in place).
    let exts =
        tlv::parse(EXT_STATELESS_CAP, &STATELESS_CAP_RECORD).expect("stateless cap record parses");
    assert_eq!(exts.stateless_cap, Some(&STATELESS_CAP_VALUE), "the 36-byte capability decodes");
    assert_eq!(
        exts.stateless_cap.unwrap().as_ptr(),
        STATELESS_CAP_RECORD[TLV_HEADER_LEN..].as_ptr(),
        "the capability is borrowed from the parsed area, not copied"
    );
    let mut out = Vec::new();
    tlv::encode(&exts, &mut out);
    assert_eq!(
        out.as_slice(),
        STATELESS_CAP_RECORD,
        "stateless cap re-encodes to its hand-written bytes"
    );
    assert_eq!(out.len(), 40, "the stateless cap record is 40 padded bytes");
}

#[test]
fn aead_tlv_all_128_masks_roundtrip() {
    const RECORD_LENS: [usize; 7] = [16, 40, 16, 8, 8, 40, 16];
    let cap = CAP_TOKEN_VALUE;
    let stateless = STATELESS_CAP_VALUE;

    for mask in 0u16..128 {
        let exts = Exts {
            deadline: (mask & EXT_DEADLINE != 0).then_some(0x0102_0304_0506_0708),
            cap_token: (mask & EXT_CAP_TOKEN != 0).then_some(&cap),
            qid_volatility: (mask & EXT_QID_VOLATILITY != 0).then_some(QidVolatility {
                class: 0x40,
                lease_gen: 0x0102_0304_0506_0708,
                granted_mode: 2,
            }),
            stream_prio: (mask & EXT_STREAM_PRIO != 0).then_some(0x8000_1234),
            obinary: mask & EXT_OBINARY != 0,
            stateless_cap: (mask & EXT_STATELESS_CAP != 0).then_some(&stateless),
            bulk_layout: (mask & EXT_BULK_LAYOUT != 0).then(|| ds::bulk::Layout::new(4096, &[0]).unwrap()),
            ..Exts::default()
        };
        assert_eq!(exts.mask(), mask, "mask() is the OR of the set fields");

        let expected_len: usize = (0..7)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| RECORD_LENS[i])
            .sum();
        assert_eq!(exts.encoded_len(), expected_len, "encoded_len is the sum of the record lengths");

        let mut area = Vec::new();
        tlv::encode(&exts, &mut area);
        assert_eq!(area.len(), expected_len, "encode writes exactly encoded_len bytes for mask {mask:#06x}");

        let back = tlv::parse(mask, &area).expect("an encoded area parses");
        assert_eq!(back, exts, "mask {mask:#06x} round-trips through encode and parse");
    }
}

#[test]
fn aead_tlv_mask_zero_is_empty_area() {
    let mut area = Vec::new();
    tlv::encode(&Exts::default(), &mut area);
    assert!(area.is_empty(), "an empty Exts encodes to a zero-length area");

    let exts = tlv::parse(0, &[]).expect("mask zero with an empty area parses");
    assert_eq!(exts, Exts::default(), "mask zero sets nothing");
}

#[test]
fn aead_tlv_parse_allocates_nothing() {
    let mut area = Vec::new();
    area.extend_from_slice(&DEADLINE_RECORD);
    area.extend_from_slice(&CAP_TOKEN_RECORD);
    area.extend_from_slice(&QID_VOLATILITY_RECORD);
    area.extend_from_slice(&STREAM_PRIO_RECORD);
    area.extend_from_slice(&OBINARY_RECORD);
    area.extend_from_slice(&STATELESS_CAP_RECORD);

    let before = allocations();
    let exts = tlv::parse(0x003f, &area).expect("the six-record area parses");
    let after = allocations();

    assert_eq!(after, before, "parse allocates nothing (zero-copy borrow)");
    assert_eq!(exts.mask(), 0x003f, "all six extensions are set");
    assert!(exts.deadline.is_some(), "deadline parsed");
    assert!(exts.cap_token.is_some(), "cap token parsed");
    assert!(exts.qid_volatility.is_some(), "volatility parsed");
    assert!(exts.stream_prio.is_some(), "stream priority parsed");
    assert!(exts.obinary, "obinary parsed");
    assert!(exts.stateless_cap.is_some(), "stateless capability parsed");
}

#[test]
fn aead_tlv_stream_prio_is_two_plus_thirty() {
    assert_eq!(tlv::stream_prio_parts(0x8000_1234), (2, 0x0000_1234), "tier is the top 2 bits");
    assert_eq!(tlv::stream_prio_parts(0x4000_0000), (1, 0), "tier 1 with zero credit");
    assert_eq!(tlv::stream_prio_parts(0x3fff_ffff), (0, 0x3fff_ffff), "tier 0 with full credit");
    assert_eq!(tlv::stream_prio_parts(0xffff_ffff), (3, 0x3fff_ffff), "top tier and credit");
}

// ---------------------------------------------------------------------------
// Task 2: every malformed area is rejected (WIRE-02, D-27).
// ---------------------------------------------------------------------------

/// Build an `EXT_QID_VOLATILITY` record with the given class byte.
fn qid_record(class: u8) -> Vec<u8> {
    let mut value = [0u8; LEN_QID_VOLATILITY];
    value[0] = class;
    value[1..9].copy_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
    value[9] = 0x02;
    build_record(2, &value)
}

#[test]
fn aead_tlv_rejects_unknown_bit() {
    assert_eq!(
        tlv::parse(0x0080, &[]).err(),
        Some("chan: tlv set bit has no record"),
        "P5A bit 7 is known mandatory and still requires its 12-byte record"
    );
    assert_eq!(
        tlv::parse(0x8000, &[]).err(),
        Some("chan: tlv set bit has no record"),
        "advisory bit 15 is allowed, but a set bit with no record is not"
    );
    assert_eq!(
        tlv::parse(EXT_DEADLINE | 0x0080, &DEADLINE_RECORD).err(),
        Some("chan: tlv set bit has no record"),
        "a missing mandatory bit 7 record rejects the whole mask"
    );
    let fence = port::chan::tlv::LeaseFence { client_id: 7, lease_generation: 9 };
    let mut area = Vec::new();
    tlv::encode(
        &Exts { lease_fence: Some(fence), ..Exts::default() },
        &mut area,
    );
    let parsed = tlv::parse(0x0080, &area).expect("typed mandatory bit 7 pane parses");
    assert_eq!(parsed.lease_fence, Some(fence));
    assert_eq!(area.len(), 16, "12-byte value plus header pads to 16");
}

#[test]
fn aead_tlv_rejects_wrong_order_and_duplicates() {
    let mut swapped = CAP_TOKEN_RECORD.to_vec();
    swapped.extend_from_slice(&DEADLINE_RECORD);
    assert_eq!(
        tlv::parse(EXT_DEADLINE | EXT_CAP_TOKEN, &swapped).err(),
        Some("chan: tlv record type out of order"),
        "a cap token before a deadline is out of order"
    );

    let mut duplicate = DEADLINE_RECORD.to_vec();
    duplicate.extend_from_slice(&DEADLINE_RECORD);
    assert_eq!(
        tlv::parse(EXT_DEADLINE | EXT_CAP_TOKEN, &duplicate).err(),
        Some("chan: tlv duplicate record type"),
        "two deadline records under two mask bits is a duplicate"
    );
}

#[test]
fn aead_tlv_rejects_bad_len_reserved_and_padding() {
    let cases: [(u16, Vec<u8>, usize, usize); 6] = [
        (EXT_DEADLINE, DEADLINE_RECORD.to_vec(), LEN_DEADLINE, 16),
        (EXT_CAP_TOKEN, CAP_TOKEN_RECORD.to_vec(), LEN_CAP_TOKEN, 40),
        (EXT_QID_VOLATILITY, QID_VOLATILITY_RECORD.to_vec(), LEN_QID_VOLATILITY, 16),
        (EXT_STREAM_PRIO, STREAM_PRIO_RECORD.to_vec(), LEN_STREAM_PRIO, 8),
        (EXT_OBINARY, OBINARY_RECORD.to_vec(), LEN_OBINARY, 8),
        (EXT_STATELESS_CAP, STATELESS_CAP_RECORD.to_vec(), LEN_STATELESS_CAP, 40),
    ];

    for (bit, record, fixed_len, padded_len) in cases {
        let mut bad = record.clone();
        bad[2..4].copy_from_slice(&((fixed_len + 1) as u16).to_le_bytes());
        assert_eq!(
            tlv::parse(bit, &bad).err(),
            Some("chan: tlv wrong value length"),
            "a len one more than the fixed length is rejected"
        );

        if fixed_len > 0 {
            let mut bad = record.clone();
            bad[2..4].copy_from_slice(&((fixed_len - 1) as u16).to_le_bytes());
            assert_eq!(
                tlv::parse(bit, &bad).err(),
                Some("chan: tlv wrong value length"),
                "a len one less than the fixed length is rejected"
            );
        }

        let mut bad = record.clone();
        bad[1] = 0x01;
        assert_eq!(
            tlv::parse(bit, &bad).err(),
            Some("chan: tlv nonzero reserved byte"),
            "a nonzero reserved byte is rejected"
        );

        if padded_len > TLV_HEADER_LEN + fixed_len {
            let mut bad = record.clone();
            let last = bad.len() - 1;
            bad[last] = 0x01;
            assert_eq!(
                tlv::parse(bit, &bad).err(),
                Some("chan: tlv nonzero padding byte"),
                "a nonzero padding byte is rejected"
            );
        }
    }
}

#[test]
fn aead_tlv_rejects_mask_area_mismatch() {
    assert_eq!(
        tlv::parse(EXT_DEADLINE, &[]).err(),
        Some("chan: tlv set bit has no record"),
        "a set bit with no record is rejected"
    );

    assert_eq!(
        tlv::parse(EXT_CAP_TOKEN, &DEADLINE_RECORD).err(),
        Some("chan: tlv record type not in mask"),
        "a record whose type bit is clear is rejected"
    );

    let mut one = DEADLINE_RECORD.to_vec();
    one.push(0x00);
    assert_eq!(
        tlv::parse(EXT_DEADLINE, &one).err(),
        Some("chan: tlv trailing bytes"),
        "one trailing byte is rejected"
    );

    let mut eight = DEADLINE_RECORD.to_vec();
    eight.extend_from_slice(&[0u8; 8]);
    assert_eq!(
        tlv::parse(EXT_DEADLINE, &eight).err(),
        Some("chan: tlv duplicate record type"),
        "a second deadline record is a duplicate, not a second deadline"
    );

    let truncated = &DEADLINE_RECORD[..TLV_HEADER_LEN + 6];
    assert_eq!(
        tlv::parse(EXT_DEADLINE, truncated).err(),
        Some("chan: tlv record value truncated"),
        "an area truncated inside a record is rejected"
    );
}

#[test]
fn aead_tlv_rejects_bad_volatility_class() {
    for bad in [0x00u8, 0x60, 0xa0, 0xe0] {
        let record = qid_record(bad);
        assert_eq!(
            tlv::parse(EXT_QID_VOLATILITY, &record).err(),
            Some("chan: tlv invalid volatility class"),
            "class {bad:#04x} is rejected"
        );
    }
    for good in [0x20u8, 0x40, 0x80] {
        let record = qid_record(good);
        assert!(
            tlv::parse(EXT_QID_VOLATILITY, &record).is_ok(),
            "class {good:#04x} is accepted"
        );
    }
}

#[test]
fn aead_tlv_record_ending_at_area_end_is_accepted() {
    let cases: [(u16, Vec<u8>, &str); 6] = [
        (EXT_DEADLINE, DEADLINE_RECORD.to_vec(), "deadline"),
        (EXT_CAP_TOKEN, CAP_TOKEN_RECORD.to_vec(), "cap token"),
        (EXT_QID_VOLATILITY, QID_VOLATILITY_RECORD.to_vec(), "volatility"),
        (EXT_STREAM_PRIO, STREAM_PRIO_RECORD.to_vec(), "stream priority"),
        (EXT_OBINARY, OBINARY_RECORD.to_vec(), "obinary"),
        (EXT_STATELESS_CAP, STATELESS_CAP_RECORD.to_vec(), "stateless cap"),
    ];
    for (bit, record, name) in cases {
        let exts = tlv::parse(bit, &record).unwrap_or_else(|e| panic!("{name} record alone parses: {e}"));
        assert_eq!(exts.mask(), bit, "the {name} record alone sets exactly its bit");
    }
}

// Silence the unused-constant lint for the fixed value lengths: the round-trip
// test above asserts the padded lengths, and these keep the contract named.
const _: [usize; 6] = [
    LEN_DEADLINE,
    LEN_CAP_TOKEN,
    LEN_QID_VOLATILITY,
    LEN_STREAM_PRIO,
    LEN_OBINARY,
    LEN_STATELESS_CAP,
];

// --- Plan 06-03 (DIST-13): the advisory ExtMask zone -----------------------

/// An unknown advisory-zone record (bits 10 and 12) is skipped cleanly after
/// its header, order, reserved and padding checks; the known records still parse.
#[test]
fn aead_tlv_advisory_zone_record_is_skipped() {
    let mut area = Vec::new();
    // A known EXT_DEADLINE record, bit 0: value 5_000_000 ns, padded to 16.
    area.extend_from_slice(&[0, 0, 8, 0]);
    area.extend_from_slice(&5_000_000u64.to_le_bytes());
    area.extend_from_slice(&[0, 0, 0, 0]);
    // Unknown advisory records, bits 12 and 13 (bits 9, 10 and 11 are typed
    // manifest/resume-selector/operation-ID records).
    area.extend_from_slice(&[12, 0, 0, 0, 0, 0, 0, 0]);
    area.extend_from_slice(&[13, 0, 4, 0, 0xA5, 0x5A, 0x00, 0x00]);

    let exts = tlv::parse(EXT_DEADLINE | (1 << 12) | (1 << 13), &area)
        .expect("an unknown advisory record must be skipped, not refused");
    assert_eq!(exts.deadline, Some(5_000_000), "the known deadline still parses");
    assert_eq!(
        exts.skipped_advisory_mask,
        (1 << 12) | (1 << 13),
        "only the unassigned advisory bits are reported skipped"
    );
}

// ---------------------------------------------------------------------------
// P4A.1: EXT_PAGE_MANIFEST bit 9 (spec §2.3, §5.2).
// ---------------------------------------------------------------------------

const MANIFEST_HEADER_LEN: usize = 32;
const MANIFEST_ENTRY_LEN: usize = 36;
const MANIFEST_MAX_ENTRIES: usize = 8;
const MANIFEST_MAX_VALUE_LEN: usize = MANIFEST_HEADER_LEN + MANIFEST_ENTRY_LEN * MANIFEST_MAX_ENTRIES;
const MANIFEST_RECORD_WORST: usize = (TLV_HEADER_LEN + MANIFEST_MAX_VALUE_LEN).next_multiple_of(8);
const MANIFEST_VALID_LENS: [u32; 8] = [4096, 1, 17, 2048, 4095, 2, 777, 4096];

fn manifest_digest(i: usize) -> [u8; 32] {
    std::array::from_fn(|j| (i as u8).wrapping_mul(31).wrapping_add(j as u8))
}

fn manifest_entries(n: usize) -> Vec<(u32, [u8; 32])> {
    (0..n).map(|i| (MANIFEST_VALID_LENS[i], manifest_digest(i))).collect()
}

fn manifest_value(
    authority_id: u32,
    qid_path: u64,
    qid_vers: u32,
    first_page_index: u64,
    entries: &[(u32, [u8; 32])],
) -> Vec<u8> {
    let mut value = Vec::with_capacity(MANIFEST_HEADER_LEN + MANIFEST_ENTRY_LEN * entries.len());
    value.push(1);
    value.push(0);
    value.extend_from_slice(&authority_id.to_le_bytes());
    value.extend_from_slice(&qid_path.to_le_bytes());
    value.extend_from_slice(&qid_vers.to_le_bytes());
    value.extend_from_slice(&first_page_index.to_le_bytes());
    value.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    value.extend_from_slice(&0u16.to_le_bytes());
    value.extend_from_slice(&32u16.to_le_bytes());
    for (valid_len, digest) in entries {
        value.extend_from_slice(&valid_len.to_le_bytes());
        value.extend_from_slice(digest);
    }
    value
}

fn manifest_model(entries: &[(u32, [u8; 32])]) -> Vec<r9_tlv::PageManifestEntry> {
    entries
        .iter()
        .map(|&(valid_len, page_blake3)| r9_tlv::PageManifestEntry { valid_len, page_blake3 })
        .collect()
}

fn manifest_fixture(n: usize) -> (r9_tlv::PageManifest, Vec<u8>) {
    let entries = manifest_entries(n);
    let manifest = r9_tlv::PageManifest::from_entries(
        0x1122_3344,
        0x0102_0304_0506_0708,
        0x5566_7788,
        0x1020_3040_5060_7080,
        &manifest_model(&entries),
    )
    .expect("valid manifest");
    let value = manifest_value(
        0x1122_3344,
        0x0102_0304_0506_0708,
        0x5566_7788,
        0x1020_3040_5060_7080,
        &entries,
    );
    (manifest, build_record(9, &value))
}

fn parse_r9_manifest_value(value: &[u8]) -> Result<r9_tlv::Exts, &'static str> {
    r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &build_record(9, value))
}

#[test]
fn aead_tlv_page_manifest_roundtrips_for_one_and_eight_entries() {
    for n in [1usize, 8] {
        let (manifest, record) = manifest_fixture(n);
        assert_eq!(manifest.page_count, n as u16);
        assert_eq!(manifest.authority_id, 0x1122_3344);
        assert_eq!(manifest.qid_path, 0x0102_0304_0506_0708);
        assert_eq!(manifest.qid_vers, 0x5566_7788);
        assert_eq!(manifest.first_page_index, 0x1020_3040_5060_7080);
        assert_eq!(manifest.entries().len(), n);
        for (i, entry) in manifest.entries().iter().enumerate() {
            assert_eq!(entry.valid_len, MANIFEST_VALID_LENS[i]);
            assert_eq!(entry.page_blake3, manifest_digest(i));
        }
        let entries = manifest_entries(n);
        let value =
            manifest_value(0x1122_3344, 0x0102_0304_0506_0708, 0x5566_7788, 0x1020_3040_5060_7080, &entries);
        assert_eq!(manifest.value_len(), MANIFEST_HEADER_LEN + MANIFEST_ENTRY_LEN * n);
        assert_eq!(manifest.encode_value().unwrap(), value);
        assert_eq!(record, build_record(9, &value));

        let expected_len = (TLV_HEADER_LEN + value.len()).next_multiple_of(8);
        let exts = r9_tlv::Exts { page_manifest: Some(manifest), ..r9_tlv::Exts::default() };
        assert_eq!(exts.mask(), r9_tlv::EXT_PAGE_MANIFEST);
        assert_eq!(exts.encoded_len(), expected_len);
        let mut area = Vec::new();
        r9_tlv::encode(&exts, &mut area);
        assert_eq!(area, record);
        let back = r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &area).unwrap();
        assert_eq!(back, exts);
        assert_eq!(back.page_manifest, Some(manifest));
        // A structurally valid bit-9 record is accepted by the port parser too.
        assert!(tlv::parse(EXT_PAGE_MANIFEST, &record).is_ok());
    }
    assert_eq!(manifest_fixture(1).1.len(), 72, "N=1 record is 72 bytes");
    assert_eq!(manifest_fixture(8).1.len(), 328, "N=8 record is 328 bytes");
    assert_eq!(r9_tlv::LEN_PAGE_MANIFEST_MAX, 320);
    assert_eq!(r9_tlv::RECORD_PAGE_MANIFEST_WORST, 328);
    assert_eq!(MANIFEST_RECORD_WORST, 328);
}

#[test]
fn aead_tlv_page_manifest_preserves_identity_and_indices() {
    let entries = manifest_entries(2);
    let identity = (0xa1b2_c3d4u32, 0x1122_3344_5566_7788u64, 0x99aa_bbccu32, 0x0011_2233_4455_6677u64);
    let value = manifest_value(identity.0, identity.1, identity.2, identity.3, &entries);
    let parsed = parse_r9_manifest_value(&value).unwrap();
    let manifest = parsed.page_manifest.unwrap();
    assert_eq!(manifest.authority_id, identity.0);
    assert_eq!(manifest.qid_path, identity.1);
    assert_eq!(manifest.qid_vers, identity.2);
    assert_eq!(manifest.first_page_index, identity.3);
    assert_eq!(manifest.page_count, 2);
    assert_eq!(manifest.entries(), manifest_model(&entries).as_slice());

    for (offset, old, new) in [
        (2usize, value[2], value[2] ^ 0x01),
        (6, value[6], value[6] ^ 0x01),
        (14, value[14], value[14] ^ 0x01),
        (18, value[18], value[18] ^ 0x01),
        (68, value[68], 2),
        (72, value[72], value[72] ^ 0x01),
        (36, value[36], value[36] ^ 0x01),
    ] {
        let mut mutated = value.clone();
        mutated[offset] = new;
        assert_ne!(mutated[offset], old);
        let changed = parse_r9_manifest_value(&mutated).unwrap().page_manifest.unwrap();
        assert_ne!(changed, manifest, "byte {offset} belongs to a preserved field");
    }
}

#[test]
fn aead_tlv_page_manifest_rejects_bad_header_lengths_and_entries() {
    let entries = manifest_entries(1);
    let value = manifest_value(0x1122_3344, 7, 9, 11, &entries);
    for len in [0usize, 31, 32, 67, 69] {
        let mut bad = value.clone();
        if len > bad.len() {
            bad.resize(len, 0);
        } else {
            bad.truncate(len);
        }
        assert_eq!(
            parse_r9_manifest_value(&bad),
            Err("tlv: wrong value length"),
            "value len {len}"
        );
    }
    let mut nine = entries.clone();
    for i in 0..8 {
        nine.push((100 + i as u32, manifest_digest(i)));
    }
    assert_eq!(
        parse_r9_manifest_value(&manifest_value(0x1122_3344, 7, 9, 11, &nine)),
        Err("tlv: wrong value length")
    );
    let mut two = entries.clone();
    two.push(entries[0]);
    let mut mismatch = manifest_value(0x1122_3344, 7, 9, 11, &two);
    mismatch[26..28].copy_from_slice(&1u16.to_le_bytes());
    assert_eq!(
        parse_r9_manifest_value(&mismatch),
        Err("tlv: bad page manifest page_count")
    );

    for (offset, byte, expected) in [
        (0usize, 0u8, "tlv: bad page manifest version"),
        (0, 2, "tlv: bad page manifest version"),
        (1, 1, "tlv: bad page manifest flags"),
        (26, 2, "tlv: bad page manifest page_count"),
        (27, 1, "tlv: bad page manifest page_count"),
        (28, 1, "tlv: bad page manifest reserved"),
        (30, 31, "tlv: bad page manifest header_len"),
        (31, 1, "tlv: bad page manifest header_len"),
    ] {
        let mut bad = value.clone();
        bad[offset] = byte;
        assert_eq!(parse_r9_manifest_value(&bad), Err(expected), "offset {offset} = {byte}");
    }
    for valid_len in [0u32, 4097, u32::MAX] {
        let mut bad = value.clone();
        bad[32..36].copy_from_slice(&valid_len.to_le_bytes());
        assert_eq!(
            parse_r9_manifest_value(&bad),
            Err("tlv: bad page manifest valid_len"),
            "valid_len {valid_len}"
        );
    }
    for valid_len in [1u32, 4096] {
        let mut good = value.clone();
        good[32..36].copy_from_slice(&valid_len.to_le_bytes());
        assert!(parse_r9_manifest_value(&good).is_ok(), "valid_len {valid_len} accepted");
    }
    assert!(r9_tlv::PageManifest::from_entries(1, 2, 3, 4, &[]).is_err());
    let mut invalid = manifest_model(&entries);
    invalid[0].valid_len = 0;
    assert!(r9_tlv::PageManifest::from_entries(1, 2, 3, 4, &invalid).is_err());
    invalid[0].valid_len = 4097;
    assert!(r9_tlv::PageManifest::from_entries(1, 2, 3, 4, &invalid).is_err());
    let mut manifest = manifest_fixture(1).0;
    manifest.page_count = 9;
    assert!(manifest.to_bytes().is_err());
    manifest.page_count = 1;
    manifest.entries[0].valid_len = 0;
    assert!(manifest.to_bytes().is_err());
}

#[test]
fn aead_tlv_page_manifest_rejects_truncation_padding_and_order() {
    let (manifest, record) = manifest_fixture(8);
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &record[..320]),
        Err("tlv: record value truncated")
    );
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &record[..record.len() - 1]),
        Err("tlv: area length is not a multiple of 8")
    );
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &record[..8]),
        Err("tlv: record value truncated")
    );
    let mut padding = record.clone();
    *padding.last_mut().unwrap() = 1;
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &padding),
        Err("tlv: nonzero padding byte")
    );
    let mut reserved = record.clone();
    reserved[1] = 1;
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &reserved),
        Err("tlv: nonzero reserved byte")
    );
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &[]),
        Err("tlv: set bit has no record")
    );
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_SACK_NACK, &record),
        Err("tlv: record type not in mask")
    );
    let mut duplicate = record.clone();
    duplicate.extend_from_slice(&record);
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &duplicate),
        Err("tlv: duplicate record type")
    );
    let deadline = build_record(0, &5_000_000u64.to_le_bytes());
    let mut out_of_order = record.clone();
    out_of_order.extend_from_slice(&deadline);
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST | r9_tlv::EXT_DEADLINE, &out_of_order),
        Err("tlv: record type out of order")
    );
    assert_eq!(
        r9_tlv::parse(r9_tlv::EXT_PAGE_MANIFEST, &record).unwrap().page_manifest,
        Some(manifest)
    );

    // The port parser still applies the shared framing checks to bit 9.
    assert!(tlv::parse(EXT_PAGE_MANIFEST, &record).is_ok());
    assert_eq!(
        tlv::parse(EXT_PAGE_MANIFEST, &padding).err(),
        Some("chan: tlv nonzero padding byte")
    );
    assert_eq!(
        tlv::parse(EXT_PAGE_MANIFEST, &reserved).err(),
        Some("chan: tlv nonzero reserved byte")
    );
    assert_eq!(
        tlv::parse(EXT_PAGE_MANIFEST, &record[..320]).err(),
        Some("chan: tlv record value truncated")
    );
    assert_eq!(
        tlv::parse(EXT_PAGE_MANIFEST, &[]).err(),
        Some("chan: tlv set bit has no record")
    );
    assert_eq!(
        tlv::parse(EXT_PAGE_MANIFEST, &duplicate).err(),
        Some("chan: tlv duplicate record type")
    );
    assert_eq!(
        tlv::parse(EXT_PAGE_MANIFEST | EXT_DEADLINE, &out_of_order).err(),
        Some("chan: tlv record type out of order")
    );
    assert_eq!(
        tlv::parse(EXT_DEADLINE, &record).err(),
        Some("chan: tlv record type not in mask")
    );
}

#[test]
fn aead_tlv_page_manifest_advisory_and_worst_case_accounting() {
    let (manifest, manifest_record) = manifest_fixture(8);
    let mut area = Vec::new();
    let exts = r9_tlv::Exts {
        deadline: Some(5_000_000),
        sack_nack: Some(r9_tlv::SackNack::default()),
        page_manifest: Some(manifest),
        ..r9_tlv::Exts::default()
    };
    r9_tlv::encode(&exts, &mut area);
    assert_eq!(&area[16..16 + 32], &build_record(8, &r9_tlv::SackNack::default().to_bytes())[..]);
    assert_eq!(&area[48..], &manifest_record[..]);
    area.extend_from_slice(&[12, 0, 0, 0, 0, 0, 0, 0]);
    area.extend_from_slice(&[13, 0, 4, 0, 0xA5, 0x5A, 0, 0]);
    let mask = r9_tlv::EXT_DEADLINE
        | r9_tlv::EXT_SACK_NACK
        | r9_tlv::EXT_PAGE_MANIFEST
        | (1 << 12)
        | (1 << 13);
    let back = r9_tlv::parse(mask, &area).unwrap();
    assert_eq!(back.deadline, Some(5_000_000));
    assert_eq!(back.sack_nack, Some(r9_tlv::SackNack::default()));
    assert_eq!(back.page_manifest, Some(manifest));
    assert_eq!(back.skipped_advisory_mask, (1 << 12) | (1 << 13));
    assert_eq!(
        back.mask(),
        r9_tlv::EXT_DEADLINE | r9_tlv::EXT_SACK_NACK | r9_tlv::EXT_PAGE_MANIFEST
    );
    assert_eq!(back.encoded_len(), 16 + 32 + 328);

    let exts = r9_tlv::Exts { page_manifest: Some(manifest), ..r9_tlv::Exts::default() };
    assert_eq!(exts.encoded_len(), 328);
    let msize = 8192u32;
    let body_len = 4096usize;
    let tlv_len = exts.encoded_len();
    let expected = port::chan::HEADER_LEN
        + tlv_len
        + port::chan::HEADER_MAC_LEN
        + body_len
        + port::chan::PAYLOAD_MAC_LEN;
    assert_eq!(port::chan::wire::packet_len(tlv_len, body_len, msize).unwrap(), expected as u32);
    assert!(port::chan::wire::packet_len(tlv_len, body_len, (expected - 1) as u32).is_err());
    assert!(MANIFEST_RECORD_WORST <= msize as usize);
}

/// A deadline of zero is already expired: the relative-budget contract says
/// the request is cancelled immediately (RFC §4.5).
#[test]
fn aead_tlv_zero_deadline_is_expired() {
    let mut area = Vec::new();
    area.extend_from_slice(&[0, 0, 8, 0]);
    area.extend_from_slice(&0u64.to_le_bytes());
    assert!(
        tlv::parse(EXT_DEADLINE, &area).is_err(),
        "a zero relative deadline is an expired request"
    );
}

#[test]
fn aead_tlv_deadline_deduction_and_expiry_match_userland_codec() {
    let exts = Exts { deadline: Some(1_000_000_000), ..Exts::default() };
    let mut area = Vec::new();
    tlv::encode(&exts, &mut area);
    let mut user_area = area.clone();
    let port_remaining = tlv::deduct_deadline(&mut area, exts.mask(), 125_000_000).unwrap();
    let user_remaining =
        r9_tlv::deduct_deadline(&mut user_area, exts.mask(), 125_000_000).unwrap();
    assert_eq!(port_remaining, 875_000_000);
    assert_eq!(user_remaining, port_remaining);
    assert_eq!(area, user_area);
    assert_eq!(tlv::parse(exts.mask(), &area).unwrap().deadline, Some(875_000_000));

    let before = area.clone();
    assert!(tlv::deduct_deadline(&mut area, exts.mask(), 1_000_000_000).is_err());
    assert!(r9_tlv::deduct_deadline(&mut user_area, exts.mask(), 1_000_000_000).is_err());
    assert_eq!(area, before);
    assert_eq!(user_area, before);
}
