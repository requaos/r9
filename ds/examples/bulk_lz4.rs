//! Host-only WC-5/6 codec timing and Rstream wire-size model.

use ds::bulk::lz4::{Scratch, expand};
use ds::bulk::{Layout, MAX_LOGICAL, PAGE};
use std::hint::black_box;
use std::time::Instant;

const ENVELOPE: usize = 28 + 16 + 32 + 16 + 8; // header, MACs, Rstream prefix, credit TLV
const ROUNDS: usize = 64;

fn percentiles(ns: &mut [u64]) -> String {
    if ns.is_empty() {
        return "-".into();
    }
    ns.sort_unstable();
    let at = |p: usize| ns[(ns.len() * p).div_ceil(100) - 1];
    format!("{}/{}/{}", at(50), at(95), at(99))
}

fn measure(label: &str, data: &[u8]) {
    let batches = data.chunks(MAX_LOGICAL).len();
    let exact = data.len() + batches * ENVELOPE;
    println!("{label}: useful={} batches={batches} exact={exact}", data.len());
    let mut scratch = Scratch::new().unwrap();
    for (mode, lz4) in [("sparse", false), ("sparse+lz4", true)] {
        let mut wire = 0;
        let mut tlvs = 0;
        let mut peak_capacity = 0;
        let mut pack_ns = Vec::with_capacity(batches * ROUNDS);
        let mut expand_ns = Vec::with_capacity(batches * ROUNDS);
        for round in 0..=ROUNDS {
            for batch in data.chunks(MAX_LOGICAL) {
                let start = Instant::now();
                let packed = if lz4 {
                    scratch.pack(black_box(batch)).unwrap()
                } else {
                    Layout::sparse(black_box(batch)).map(|l| (l, l.pack_sparse(batch).unwrap()))
                };
                let elapsed = start.elapsed();
                if round > 0 {
                    pack_ns.push(elapsed.as_nanos() as u64);
                }
                let Some((layout, stored)) = packed else {
                    if round == 0 {
                        wire += ENVELOPE + batch.len();
                    }
                    continue;
                };
                let start = Instant::now();
                let out = if lz4 {
                    expand(&layout, black_box(&stored)).unwrap()
                } else {
                    layout.expand_sparse(black_box(&stored)).unwrap()
                };
                let elapsed = start.elapsed();
                assert_eq!(out, batch);
                if round > 0 {
                    expand_ns.push(elapsed.as_nanos() as u64);
                } else {
                    let metadata = (4 + layout.value_len()).next_multiple_of(8);
                    assert!(metadata + stored.len() < batch.len());
                    tlvs += metadata;
                    wire += ENVELOPE + metadata + stored.len();
                    peak_capacity = peak_capacity.max(stored.capacity());
                }
            }
        }
        let total_ns = pack_ns.iter().chain(&expand_ns).sum::<u64>() / ROUNDS as u64;
        println!(
            "  {mode}: wire={wire} tlv={tlvs} selected={} peak_stored_capacity={peak_capacity} codec_ns/pass={total_ns} pack_ns={} expand_ns={}",
            expand_ns.len() / ROUNDS,
            percentiles(&mut pack_ns),
            percentiles(&mut expand_ns)
        );
    }
}

fn main() -> std::io::Result<()> {
    println!(
        "{ROUNDS} timed passes after warmup; per-batch ns p50/p95/p99; expand only for selected batches"
    );
    let mut data = vec![0; 256 * PAGE];
    measure("zero", &data);
    let mut state = 1u64;
    for b in &mut data {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        *b = (state >> 56) as u8;
    }
    measure("random", &data);
    let mut records = data.clone();
    for record in records.chunks_exact_mut(64) {
        record[8..].fill(0);
    }
    measure("records", &records);
    for (i, page) in data.chunks_mut(PAGE).enumerate() {
        match i % 4 {
            0 | 1 => page.fill(0),
            2 => page.fill(0x5a),
            _ => (),
        }
    }
    measure("mixed+tail", &data[..data.len() - 1]);
    for path in std::env::args().skip(1) {
        measure(&path, &std::fs::read(&path)?);
    }
    Ok(())
}
