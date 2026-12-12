mod common;

use common::*;
use r9_infer::gguf::GgufFile;
use r9_infer::venti_weights::{MemBlockStore, Score, WeightError, WeightIngest, WeightManifest};
use venti::blockdev::SparseDevice;
use venti::format;
use venti::store::{OpenOptions, VentiStore};

fn shard_a() -> GgufFile {
    let shared = TinyLcg(11).fill(64, 0.5);
    let own = TinyLcg(12).fill(64, 0.5);
    let bytes = GgufBuilder::default()
        .tensor(TensorSpec::f32("blk.0.attn_q.weight", &[8, 8], &shared))
        .tensor(TensorSpec::f32("blk.1.attn_q.weight", &[8, 8], &own))
        .build();
    GgufFile::parse(&bytes).unwrap()
}

fn shard_b() -> GgufFile {
    let shared = TinyLcg(11).fill(64, 0.5);
    let own = TinyLcg(13).fill(64, 0.5);
    let bytes = GgufBuilder::default()
        .tensor(TensorSpec::f32("blk.0.attn_q.weight", &[8, 8], &shared))
        .tensor(TensorSpec::f32("blk.0.attn_k.weight", &[8, 8], &own))
        .build();
    GgufFile::parse(&bytes).unwrap()
}

#[test]
fn identical_layer_tensors_deduplicate_across_shards() {
    let mut store = MemBlockStore::new();
    let mut ingest = WeightIngest::new();
    let first = ingest.ingest_shard(&mut store, &shard_a()).unwrap();
    let second = ingest.ingest_shard(&mut store, &shard_b()).unwrap();
    assert_eq!((first, second), (0, 1));
    assert_eq!(ingest.references(), 4);
    assert_eq!(ingest.unique_blocks(), 3);
    let manifest = ingest.finish().unwrap();

    assert_eq!(manifest.shards().len(), 2);
    assert_eq!(manifest.unique_blocks(), 3);
    assert_eq!(manifest.qid_type(), r9_infer::venti_weights::QTIMMUTABLE);
    assert_eq!(manifest.qid_type(), 0x20);
    assert!(manifest.unique_bytes() < manifest.referenced_bytes());

    let from_a = manifest.tensor(0, "blk.0.attn_q.weight").unwrap();
    let from_b = manifest.tensor(1, "blk.0.attn_q.weight").unwrap();
    assert_eq!(from_a.blocks, from_b.blocks);
    assert_eq!(from_a.blocks[0].score, from_b.blocks[0].score);
    assert_ne!(
        manifest.tensor(0, "blk.1.attn_q.weight").unwrap().blocks,
        manifest.tensor(1, "blk.0.attn_k.weight").unwrap().blocks
    );

    let original = shard_a();
    let tensor = original.tensor("blk.0.attn_q.weight").unwrap();
    let expected = original.tensor_data(tensor).unwrap();
    let loaded = manifest.load_tensor(&store, 0, "blk.0.attn_q.weight").unwrap();
    assert_eq!(loaded, expected);
    manifest.verify(&store).unwrap();
}

#[test]
fn manifest_encoding_is_canonical_and_tagged() {
    let mut store = MemBlockStore::new();
    let mut ingest = WeightIngest::new();
    ingest.ingest_shard(&mut store, &shard_a()).unwrap();
    let digest_of_a = ingest.finish().unwrap().digest();

    let mut store = MemBlockStore::new();
    let mut ingest = WeightIngest::new();
    ingest.ingest_shard(&mut store, &shard_b()).unwrap();
    let digest_of_b = ingest.finish().unwrap().digest();
    assert_ne!(digest_of_a, digest_of_b);

    let mut store = MemBlockStore::new();
    let mut ingest = WeightIngest::new();
    ingest.ingest_shard(&mut store, &shard_a()).unwrap();
    ingest.ingest_shard(&mut store, &shard_b()).unwrap();
    let manifest = ingest.finish().unwrap();
    let encoded = manifest.encode();
    let decoded = WeightManifest::decode_bytes(&encoded).unwrap();
    assert_eq!(decoded.digest(), manifest.digest());
    assert_eq!(decoded.entries(), manifest.entries());
    assert_eq!(decoded.shards(), manifest.shards());
    assert_eq!(decoded.unique_blocks(), manifest.unique_blocks());
    assert_eq!(decoded.encode(), encoded);
    assert_eq!(manifest.digest().hex().len(), 64);

    let mut bad_tag = encoded.clone();
    let last = bad_tag.len() - 1;
    bad_tag[last] ^= 0xff;
    assert!(matches!(
        WeightManifest::decode_bytes(&bad_tag).unwrap_err(),
        WeightError::Manifest("manifest tag does not match its body")
    ));

    let mut bad_body = encoded.clone();
    bad_body[40] ^= 0x01;
    assert!(WeightManifest::decode_bytes(&bad_body).is_err());

    for len in [0usize, 8, 31, encoded.len() - 1] {
        assert!(WeightManifest::decode_bytes(&encoded[..len]).is_err());
    }
}

#[test]
fn a_corrupt_block_fails_closed() {
    let mut store = MemBlockStore::new();
    let mut ingest = WeightIngest::new();
    ingest.ingest_shard(&mut store, &shard_a()).unwrap();
    let manifest = ingest.finish().unwrap();
    let score = manifest.tensor(0, "blk.0.attn_q.weight").unwrap().blocks[0].score;
    assert!(store.corrupt(&score));
    assert!(matches!(
        manifest.load_tensor(&store, 0, "blk.0.attn_q.weight").unwrap_err(),
        WeightError::Corruption(found) if found == score
    ));
    assert!(matches!(
        manifest.verify(&store).unwrap_err(),
        WeightError::Corruption(found) if found == score
    ));
    assert_eq!(Score::of(b"hello").hex().len(), 64);
}

#[test]
fn a_large_tensor_is_split_into_venti_sized_blocks() {
    let values = TinyLcg(21).fill(20_000, 0.5);
    let bytes = GgufBuilder::default()
        .tensor(TensorSpec::f32("blk.0.attn_q.weight", &[20_000], &values))
        .build();
    let file = GgufFile::parse(&bytes).unwrap();
    let mut store = MemBlockStore::new();
    let mut ingest = WeightIngest::new();
    ingest.ingest_shard(&mut store, &file).unwrap();
    let manifest = ingest.finish().unwrap();
    let entry = manifest.tensor(0, "blk.0.attn_q.weight").unwrap();
    assert_eq!(entry.byte_size, 80_000);
    assert_eq!(entry.blocks.len(), 2);
    assert_eq!(entry.blocks[0].len as usize, r9_infer::venti_weights::WEIGHT_BLOCK);
    assert_eq!(entry.blocks[1].len as usize, 80_000 - r9_infer::venti_weights::WEIGHT_BLOCK);
    let expected = file.tensor_data(file.tensor("blk.0.attn_q.weight").unwrap()).unwrap();
    assert_eq!(manifest.load_tensor(&store, 0, "blk.0.attn_q.weight").unwrap(), expected);
}

#[test]
fn venti_store_round_trip_and_dedup() {
    let size = format::MIN_DEVICE_SIZE.max(16 * 1024 * 1024);
    let mut dev = SparseDevice::new(size);
    format::format(&mut dev).unwrap();
    let (mut store, _report) =
        VentiStore::open_heap(dev, OpenOptions { budget_bytes: 64 * 1024 * 1024, sizing: None })
            .unwrap();
    let file = shard_a();
    let mut ingest = WeightIngest::new();
    ingest.ingest_shard(&mut store, &file).unwrap();
    ingest.ingest_shard(&mut store, &file).unwrap();
    let manifest = ingest.finish().unwrap();
    assert_eq!(ingest_references(&manifest), 4);
    assert_eq!(manifest.unique_blocks(), 2);
    assert_eq!(manifest.unique_bytes() * 2, manifest.referenced_bytes());

    let tensor = file.tensor("blk.1.attn_q.weight").unwrap();
    let expected = file.tensor_data(tensor).unwrap();
    let loaded = manifest.load_tensor(&store, 0, "blk.1.attn_q.weight").unwrap();
    assert_eq!(loaded, expected);
    manifest.verify(&store).unwrap();

    // The same bytes are one Venti block, whichever shard names them.
    let first = manifest.tensor(0, "blk.0.attn_q.weight").unwrap();
    let second = manifest.tensor(1, "blk.0.attn_q.weight").unwrap();
    assert_eq!(first.blocks[0].score, second.blocks[0].score);
    assert_eq!(store.get(&first.blocks[0].score.0).unwrap().len(), 256);
}

fn ingest_references(manifest: &WeightManifest) -> u64 {
    manifest.entries().iter().map(|entry| entry.blocks.len() as u64).sum()
}
