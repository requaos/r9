//! STOR-01, STOR-04: the codec seam — a 64 KiB block and a 4 KiB page
//! round-trip, incompressible data falls back to `COMPRESS_NONE`, the score
//! is identical across compression states, and a tag that lies is refused.

mod support;

use std::cell::RefCell;
use std::rc::Rc;

use support::{CountingDevice, FailingCompressor, LyingCompressor, RecordingCompressor};

use venti::VentiError;
use venti::blockdev::{BlockDevice, MemDevice};
use venti::compress::{CompressError, CompressLevel, Compressor, NoCompressor, ZstdCodec};
use venti::format;
use venti::score::score_of;
use venti::store::{OpenOptions, PutOptions, StoredRaw, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType, COMPRESS_NONE, COMPRESS_ZSTD};

type Inner = ds::tpht::store::BoxedStore<5>;

const MIB: usize = 1024 * 1024;

fn options() -> OpenOptions {
    OpenOptions { budget_bytes: 64 * MIB as u64, sizing: None }
}

fn fresh() -> MemDevice {
    let mut dev = MemDevice::new(16 * MIB);
    format::format(&mut dev).expect("the device formats");
    dev
}

fn open<D: BlockDevice>(
    dev: D,
    compressor: Box<dyn venti::compress::Compressor>,
) -> VentiStore<D, Inner> {
    let (mut store, _) = VentiStore::open_heap(dev, options()).expect("the store opens");
    store.set_compressor(compressor);
    store
}

/// A `MemDevice` that counts payload writes, with the counters cloned out.
fn counting() -> (CountingDevice, support::Counter, support::Counter) {
    let mut mem = MemDevice::new(16 * MIB);
    let geometry = format::format(&mut mem).expect("the device formats");
    let dev = CountingDevice::new(mem, geometry.arena_start);
    let writes = dev.payload_writes.clone();
    let bytes = dev.payload_bytes.clone();
    (dev, writes, bytes)
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn random_bytes(len: usize) -> Vec<u8> {
    let mut rng = SplitMix64(0x0505_1313_A5A5_5A5A);
    let mut out = vec![0u8; len];
    for chunk in out.chunks_exact_mut(8) {
        chunk.copy_from_slice(&rng.next().to_le_bytes());
    }
    out
}

fn text_block(len: usize) -> Vec<u8> {
    let phrase = b"plan9 r9 venti fossil snapshot retention arena block tag score ";
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        out.extend_from_slice(phrase);
    }
    out.truncate(len);
    out
}

#[test]
fn the_codec_round_trips_a_64_kib_block_and_a_4_kib_page() {
    let codec = ZstdCodec;
    for len in [BLOCK_SIZE, 4096] {
        let block = text_block(len);
        let mut compressed = vec![0u8; BLOCK_SIZE];
        let stored =
            codec.compress(&block, CompressLevel::Three, &mut compressed).expect("text compresses");
        assert!(stored < len, "a text block must shrink ({stored} of {len})");

        let mut back = vec![0u8; BLOCK_SIZE];
        let decoded =
            codec.decompress(&compressed[..stored], len, &mut back).expect("the frame decodes");
        assert_eq!(decoded, len);
        assert_eq!(&back[..len], &block[..], "the {len}-byte block round-trips");
    }
}

#[test]
fn a_short_destination_is_refused_and_the_original_size_is_bounded() {
    let codec = ZstdCodec;
    let block = text_block(4096);
    let mut one_byte = [0u8; 1];
    assert_eq!(
        codec.compress(&block, CompressLevel::Three, &mut one_byte),
        Err(CompressError::BufferTooSmall)
    );

    let mut compressed = vec![0u8; BLOCK_SIZE];
    let stored = codec.compress(&block, CompressLevel::Three, &mut compressed).unwrap();
    let mut back = vec![0u8; BLOCK_SIZE];
    assert_eq!(
        codec.decompress(&compressed[..stored], BLOCK_SIZE + 1, &mut back),
        Err(CompressError::Corrupt),
        "a declared original_size above one super-block is refused"
    );
    assert_eq!(
        codec.decompress(&compressed[..stored], 4096, &mut back[..4095]),
        Err(CompressError::BufferTooSmall)
    );
    let mut small = [0u8; 100];
    assert_eq!(
        codec.decompress(&compressed[..stored], 100, &mut small),
        Err(CompressError::Corrupt),
        "a frame that wants more than original_size is refused, never truncated"
    );
}

#[test]
fn a_compressible_block_is_stored_smaller_tagged_zstd_and_reads_back() {
    let (dev, _writes, payload_bytes) = counting();
    let mut store = open(dev, Box::new(ZstdCodec));

    let block = text_block(BLOCK_SIZE);
    let outcome = store.put(BlockType::Data, &block).expect("the block stores");
    assert_eq!(outcome.stored_raw, None, "a compressible block is not a fallback");
    assert!(payload_bytes.get() < BLOCK_SIZE as u64, "the payload is smaller than the block");

    let tag = store.tag_of(&outcome.score).expect("the tag reads");
    assert_eq!(tag.compression_algo, COMPRESS_ZSTD);
    assert_eq!(tag.original_size, BLOCK_SIZE as u64);
    assert_eq!(tag.compressed_size, payload_bytes.get());
    assert!(tag.compressed_size < tag.original_size);
    assert_eq!(store.get(&outcome.score).expect("the block reads"), block);
}

#[test]
fn a_4_kib_page_round_trips_through_the_store() {
    let mut store = open(fresh(), Box::new(ZstdCodec));
    let page = text_block(4096);
    let outcome = store.put(BlockType::Data, &page).expect("the page stores");
    let tag = store.tag_of(&outcome.score).expect("the tag reads");
    assert_eq!(tag.compression_algo, COMPRESS_ZSTD);
    assert_eq!(tag.original_size, 4096);
    assert_eq!(store.get(&outcome.score).expect("the page reads"), page);
}

#[test]
fn incompressible_bytes_are_stored_raw_and_tagged_none() {
    let (dev, _writes, payload_bytes) = counting();
    let mut store = open(dev, Box::new(ZstdCodec));

    let noise = random_bytes(BLOCK_SIZE);
    let outcome = store.put(BlockType::Data, &noise).expect("the block stores");
    assert_eq!(outcome.stored_raw, Some(StoredRaw::NotSmaller));
    assert_eq!(payload_bytes.get(), BLOCK_SIZE as u64, "the plaintext is written once");

    let tag = store.tag_of(&outcome.score).expect("the tag reads");
    assert_eq!(tag.compression_algo, COMPRESS_NONE);
    assert_eq!(tag.compressed_size, BLOCK_SIZE as u64);
    assert_eq!(tag.original_size, BLOCK_SIZE as u64);
    assert_eq!(store.get(&outcome.score).expect("the block reads"), noise);
}

#[test]
fn a_codec_that_outputs_the_plaintexts_size_is_still_stored_raw() {
    let levels = Rc::new(RefCell::new(Vec::new()));
    let mut store = open(fresh(), Box::new(RecordingCompressor { levels }));

    let bytes = b"the same size is not smaller (D-22)";
    let outcome = store.put(BlockType::Data, bytes).expect("the block stores");
    assert_eq!(outcome.stored_raw, Some(StoredRaw::NotSmaller));
    assert_eq!(store.tag_of(&outcome.score).unwrap().compression_algo, COMPRESS_NONE);
    assert_eq!(store.get(&outcome.score).expect("the block reads").as_slice(), bytes);
}

#[test]
fn the_score_is_identical_across_compression_states_and_dedup_ignores_them() {
    let plaintext = text_block(8192);

    let mut raw_store = open(fresh(), Box::new(NoCompressor));
    let raw_outcome = raw_store.put(BlockType::Data, &plaintext).expect("the raw store stores");

    let mut zstd_store = open(fresh(), Box::new(ZstdCodec));
    let zstd_outcome = zstd_store.put(BlockType::Data, &plaintext).expect("the codec store stores");

    assert_eq!(raw_outcome.score, score_of(&plaintext));
    assert_eq!(zstd_outcome.score, raw_outcome.score, "compression cannot move the score");
    assert_eq!(raw_store.tag_of(&raw_outcome.score).unwrap().compression_algo, COMPRESS_NONE);
    assert_eq!(zstd_store.tag_of(&zstd_outcome.score).unwrap().compression_algo, COMPRESS_ZSTD);
    assert_eq!(raw_store.get(&raw_outcome.score).unwrap(), plaintext);
    assert_eq!(zstd_store.get(&zstd_outcome.score).unwrap(), plaintext);

    // One store: a block first stored raw is already present after the codec
    // is installed, and the second put writes no payload.
    let (dev, writes, _bytes) = counting();
    let mut store = open(dev, Box::new(NoCompressor));
    let first = store.put(BlockType::Data, &plaintext).expect("the raw put stores");
    let writes_after_first = writes.get();
    store.set_compressor(Box::new(ZstdCodec));
    let second = store.put(BlockType::Data, &plaintext).expect("the second put dedups");
    assert!(second.already_present);
    assert_eq!(second.entry_offset, first.entry_offset);
    assert_eq!(writes.get(), writes_after_first, "dedup happens before compression");
}

#[test]
fn a_codec_error_stores_raw_and_records_the_reason() {
    let mut store = open(fresh(), Box::new(FailingCompressor));
    let bytes = b"a codec failure is not fatal";
    let outcome = store.put(BlockType::Data, bytes).expect("the block stores anyway");
    assert_eq!(outcome.stored_raw, Some(StoredRaw::Codec(CompressError::Corrupt)));
    assert_eq!(store.tag_of(&outcome.score).unwrap().compression_algo, COMPRESS_NONE);
    assert_eq!(store.get(&outcome.score).expect("the raw block reads"), bytes);
}

#[test]
fn a_tag_that_says_zstd_over_junk_is_refused() {
    let mut store = open(fresh(), Box::new(LyingCompressor));
    let outcome = store.put(BlockType::Data, &text_block(4096)).expect("the lying put stores");
    assert_eq!(store.tag_of(&outcome.score).unwrap().compression_algo, COMPRESS_ZSTD);

    store.set_compressor(Box::new(ZstdCodec));
    match store.get(&outcome.score) {
        Err(VentiError::Corrupt(_)) => {}
        other => panic!("a junk frame must refuse, got {other:?}"),
    }
}

#[test]
fn a_zstd_tag_with_no_codec_built_is_refused() {
    let mut store = open(fresh(), Box::new(ZstdCodec));
    let outcome = store.put(BlockType::Data, &text_block(4096)).expect("the block stores");
    assert_eq!(store.tag_of(&outcome.score).unwrap().compression_algo, COMPRESS_ZSTD);

    store.set_compressor(Box::new(NoCompressor));
    match store.get(&outcome.score) {
        Err(VentiError::Corrupt(_)) => {}
        other => panic!("a zstd tag with COMPRESS_NONE installed must refuse, got {other:?}"),
    }
}

#[test]
fn the_decompression_buffer_is_original_size_not_compressed_size() {
    let mut store = open(fresh(), Box::new(ZstdCodec));
    let zero = vec![0u8; BLOCK_SIZE];
    let outcome = store.put(BlockType::Data, &zero).expect("the block stores");
    let tag = store.tag_of(&outcome.score).expect("the tag reads");
    assert!(tag.compressed_size < 64, "a zero block compresses to a handful of bytes");
    assert_eq!(tag.original_size, BLOCK_SIZE as u64);
    assert_eq!(
        store.get(&outcome.score).expect("a compressed_size-sized buffer would fail here"),
        zero
    );
}

#[test]
fn a_put_asks_for_level_three_and_put_with_passes_its_level() {
    let levels = Rc::new(RefCell::new(Vec::new()));
    let mut store = open(fresh(), Box::new(RecordingCompressor { levels: levels.clone() }));

    store.put(BlockType::Data, b"one").expect("the block stores");
    store
        .put_with(PutOptions::new(BlockType::Data, CompressLevel::One), b"two")
        .expect("the block stores");
    store
        .put_with(PutOptions::new(BlockType::Data, CompressLevel::Nine), b"three")
        .expect("the block stores");

    assert_eq!(
        *levels.borrow(),
        vec![CompressLevel::Three, CompressLevel::One, CompressLevel::Nine],
        "put is level 3; put_with passes its level through"
    );
}

#[test]
fn a_block_larger_than_the_super_block_is_refused() {
    let mut store = open(fresh(), Box::new(ZstdCodec));
    assert_eq!(
        store.put(BlockType::Data, &vec![0u8; BLOCK_SIZE + 1]),
        Err(VentiError::BlockTooLarge)
    );
}

#[test]
fn a_tag_for_an_unknown_score_is_not_found() {
    let store = open(fresh(), Box::new(ZstdCodec));
    assert_eq!(store.tag_of(&score_of(b"never stored")), Err(VentiError::NotFound));
}
