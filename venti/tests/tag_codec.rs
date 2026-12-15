//! STOR-08: the 64-byte tag record and the address arithmetic round-trip
//! past 32 bits.  The test crate has std; the library does not.

use core::mem::{offset_of, size_of};

use venti::score::{Score, chain_fold, head_fold, score_of};
use venti::tag::{
    BLOCK_SIZE, BlockType, CompressionAlgo, TAG_ENTRY_SIZE, TAG_SLAB_SIZE, TAGS_PER_SLAB, TagEntry,
    TagError, TagTable, block_slot_of_tag_addr, tag_addr,
};

fn entry() -> TagEntry {
    TagEntry {
        blake3_tag: [0xAB; 32],
        offset: 4096,
        compressed_size: 4096,
        original_size: BLOCK_SIZE as u64,
        block_type: BlockType::Pointer as u8,
        compression_algo: CompressionAlgo::Lz4 as u8,
        _reserved: [0; 6],
    }
}

#[test]
fn tag_entry_is_exactly_64_bytes_in_the_agreed_order() {
    assert_eq!(size_of::<TagEntry>(), TAG_ENTRY_SIZE, "the tag is 64 bytes (D-10)");
    assert_eq!(offset_of!(TagEntry, blake3_tag), 0, "the score is first (D-10)");
    assert_eq!(offset_of!(TagEntry, offset), 32, "offset follows the score (D-10)");
    assert_eq!(offset_of!(TagEntry, compressed_size), 40, "compressed_size follows (D-10)");
    assert_eq!(offset_of!(TagEntry, original_size), 48, "original_size follows (D-10)");
    assert_eq!(offset_of!(TagEntry, block_type), 56, "block_type follows (D-10)");
    assert_eq!(offset_of!(TagEntry, compression_algo), 57, "compression_algo follows (D-10)");
    assert_eq!(offset_of!(TagEntry, _reserved), 58, "the six reserved bytes close it (D-10)");
    assert_eq!(TAG_ENTRY_SIZE, 64, "the record size is a named constant");
    assert_eq!(TAGS_PER_SLAB, 16, "sixteen records tile the 1 KiB slab");
    assert_eq!(TAG_SLAB_SIZE, TAGS_PER_SLAB * TAG_ENTRY_SIZE, "the slab is exactly sixteen tags");
}

#[test]
fn fields_round_trip_little_endian_byte_for_byte() {
    let e = entry();
    let mut bytes = [0u8; TAG_ENTRY_SIZE];
    e.encode(&mut bytes);

    assert_eq!(&bytes[0..32], &[0xAB; 32], "the score occupies bytes 0..32");
    assert_eq!(&bytes[32..40], &4096u64.to_le_bytes(), "offset is little-endian at byte 32");
    assert_eq!(
        &bytes[40..48],
        &4096u64.to_le_bytes(),
        "compressed_size is little-endian at byte 40"
    );
    assert_eq!(
        &bytes[48..56],
        &(BLOCK_SIZE as u64).to_le_bytes(),
        "original_size is little-endian at byte 48"
    );
    assert_eq!(bytes[56], BlockType::Pointer as u8, "block_type is one byte at 56");
    assert_eq!(bytes[57], CompressionAlgo::Lz4 as u8, "compression_algo is one byte at 57");
    assert_eq!(&bytes[58..64], &[0u8; 6], "the reserved bytes encode as zero");

    assert_eq!(TagEntry::decode(&bytes).unwrap(), e, "every field round-trips");
}

#[test]
fn a_full_64_kib_block_round_trips_its_sizes() {
    let e = TagEntry {
        blake3_tag: [7; 32],
        offset: 0,
        compressed_size: BLOCK_SIZE as u64,
        original_size: BLOCK_SIZE as u64,
        block_type: BlockType::Data as u8,
        compression_algo: CompressionAlgo::None as u8,
        _reserved: [0; 6],
    };
    let mut bytes = [0u8; TAG_ENTRY_SIZE];
    e.encode(&mut bytes);
    let back = TagEntry::decode(&bytes).unwrap();
    assert_eq!(back.original_size, 65_536, "a 65,536-byte original_size round-trips");
    assert_eq!(back.compressed_size, 65_536, "a 65,536-byte compressed_size round-trips");
}

#[test]
fn block_2_to_the_33_and_a_tag_address_past_4_gib_round_trip() {
    let tag_start = 65_536u64;
    let block = 1u64 << 33;
    let addr = tag_addr(tag_start, block, 15).expect("block 2^33 and slot 15 have an address");
    assert_eq!(addr, tag_start + block * 1_024 + 15 * 64, "the address is the slab's last slot");
    assert!(addr > u32::MAX as u64, "the tag address is past 4 GiB: {addr}");
    assert_eq!(
        block_slot_of_tag_addr(tag_start, addr),
        Some((block, 15)),
        "the address names its block and slot exactly"
    );

    for slot in 0..TAGS_PER_SLAB as u8 {
        let a = tag_addr(tag_start, 0, slot).unwrap();
        assert_eq!(
            block_slot_of_tag_addr(tag_start, a),
            Some((0, slot)),
            "slot {slot} round-trips"
        );
    }
    assert_eq!(tag_addr(tag_start, 0, 16), None, "slot 16 does not exist");
    assert_eq!(tag_addr(u64::MAX - 1, 1, 0), None, "the arithmetic is checked, not wrapped");
    assert_eq!(tag_addr(tag_start, u64::MAX, 0), None, "a block count overflow is refused");
    assert_eq!(block_slot_of_tag_addr(tag_start, tag_start - 1), None, "before the tag region");
    assert_eq!(
        block_slot_of_tag_addr(tag_start, tag_start + 1),
        None,
        "an unaligned address names no slot"
    );
}

#[test]
fn decode_refuses_malformed_records_instead_of_panicking() {
    let mut bytes = [0u8; TAG_ENTRY_SIZE];
    entry().encode(&mut bytes);

    let mut too_far = bytes;
    too_far[32..40].copy_from_slice(&BLOCK_SIZE.to_le_bytes());
    too_far[40..48].copy_from_slice(&64u64.to_le_bytes());
    assert_eq!(
        TagEntry::decode(&too_far).unwrap_err(),
        TagError::BlockBounds,
        "offset + compressed_size past 65,536 is refused"
    );

    let mut huge_original = bytes;
    huge_original[48..56].copy_from_slice(&(BLOCK_SIZE as u64 + 1).to_le_bytes());
    assert_eq!(
        TagEntry::decode(&huge_original).unwrap_err(),
        TagError::OriginalTooLarge,
        "an original_size above 65,536 is refused"
    );

    let mut bad_type = bytes;
    bad_type[56] = 4;
    assert_eq!(
        TagEntry::decode(&bad_type).unwrap_err(),
        TagError::BadBlockType,
        "an unknown block type is refused"
    );

    let mut bad_algo = bytes;
    bad_algo[57] = 3;
    assert_eq!(
        TagEntry::decode(&bad_algo).unwrap_err(),
        TagError::BadCompressionAlgo,
        "an unknown compression algorithm is refused"
    );

    let mut offset_at_end = bytes;
    offset_at_end[32..40].copy_from_slice(&(BLOCK_SIZE as u64).to_le_bytes());
    offset_at_end[40..48].copy_from_slice(&0u64.to_le_bytes());
    assert_eq!(
        TagEntry::decode(&offset_at_end).unwrap_err(),
        TagError::BlockBounds,
        "offset == BLOCK_SIZE even with zero compressed_size is refused"
    );
}

#[test]
fn the_tag_table_refuses_a_short_slab_and_a_slot_past_sixteen() {
    let mut short = [0u8; TAG_SLAB_SIZE - 1];
    assert_eq!(
        TagTable::new(&mut short).unwrap_err(),
        TagError::ShortSlab,
        "a short slab is refused"
    );

    let mut slab = [0u8; TAG_SLAB_SIZE];
    let table = TagTable::new(&mut slab).expect("a full slab");
    assert_eq!(table.entry(16).unwrap_err(), TagError::SlotOutOfRange, "slot 16 is refused");
    assert_eq!(table.entry(255).unwrap_err(), TagError::SlotOutOfRange, "slot 255 is refused");
    assert!(table.is_empty(0).unwrap(), "a zeroed slab has no tags");
    assert_eq!(table.entry(0).unwrap_err(), TagError::Empty, "an empty slot has no entry");
}

#[test]
fn the_tag_table_sets_reads_and_clears_one_slab() {
    let mut slab = [0u8; TAG_SLAB_SIZE];
    let mut table = TagTable::new(&mut slab).expect("a full slab");
    let e = entry();

    table.set(3, &e).expect("slot 3 holds a tag");
    assert!(!table.is_empty(3).unwrap(), "the written slot is not empty");
    assert_eq!(table.entry(3).unwrap(), e, "the tag reads back exactly");
    assert!(table.is_empty(4).unwrap(), "a neighbouring slot stays empty");

    table.clear(3).expect("slot 3 clears");
    assert!(table.is_empty(3).unwrap(), "the cleared slot is empty");
    assert_eq!(table.entry(3).unwrap_err(), TagError::Empty, "a cleared slot has no entry");
}

#[test]
fn the_score_is_blake3_over_the_plaintext_and_compression_does_not_change_it() {
    let plaintext = b"abc";
    let expected: Score = crypto::mac::blake3_hash(plaintext);
    assert_eq!(score_of(plaintext), expected, "the score is crypto::mac::blake3_hash (D-09)");

    let mut none = [0u8; TAG_ENTRY_SIZE];
    let mut zstd = [0u8; TAG_ENTRY_SIZE];
    let base = TagEntry {
        blake3_tag: expected,
        offset: 0,
        compressed_size: 3,
        original_size: 3,
        block_type: BlockType::Data as u8,
        compression_algo: CompressionAlgo::None as u8,
        _reserved: [0; 6],
    };
    base.encode(&mut none);
    let compressed = TagEntry { compression_algo: CompressionAlgo::Zstd as u8, ..base };
    compressed.encode(&mut zstd);
    assert_eq!(&none[0..32], &zstd[0..32], "the score does not move when the tag says compressed");
    assert_ne!(none[57], zstd[57], "the two tags do differ in their algorithm byte");
}

#[test]
fn folds_are_the_two_little_endian_halves() {
    let mut score: Score = [0; 32];
    for (i, byte) in score.iter_mut().enumerate() {
        *byte = i as u8;
    }
    assert_eq!(head_fold(&score), u64::from_le_bytes([0, 1, 2, 3, 4, 5, 6, 7]));
    assert_eq!(chain_fold(&score), u64::from_le_bytes([8, 9, 10, 11, 12, 13, 14, 15]));
}
