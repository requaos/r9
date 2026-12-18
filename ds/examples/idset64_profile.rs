//! IS-0 storage probe. Run one shape per process to measure resident memory.

use ds::clientset::ClientSet;
use ds::idset64::{IdSet64, Limits};
use ds::roaring::RoaringBitmap;
use std::hint::black_box;
use std::time::Instant;

type Bucket = (u32, ClientSet);

fn main() {
    let shape = std::env::args()
        .nth(1)
        .expect("expected empty, sparse, scattered, runs, bitmap or decode FILE");
    if shape == "decode" {
        let bytes = std::fs::read(std::env::args().nth(2).expect("expected a frame path")).unwrap();
        let mut limits = Limits {
            bytes: 16 << 20,
            buckets: 262144,
            containers: 524288,
            members: 1 << 32,
            charge: 96 << 20,
        };
        let start = Instant::now();
        let set = IdSet64::decode_charged(&bytes, &mut limits).unwrap();
        let elapsed = start.elapsed();
        println!("{} bytes, {} members, decode {elapsed:?}", bytes.len(), set.len());
        black_box((bytes, set));
        return;
    }
    let mut buckets: Vec<Bucket> = Vec::new();
    match shape.as_str() {
        "empty" => (),
        "sparse" | "scattered" => {
            buckets.reserve_exact(262_144);
            for high in 0..262_144 {
                let mut low = ClientSet::new();
                if shape == "sparse" {
                    low.insert(high);
                } else {
                    for id in [0, 2, 4, 6, 8, 65_537] {
                        low.insert(id);
                    }
                }
                buckets.push((high, low));
            }
        }
        "runs" => {
            let mut low = RoaringBitmap::new();
            low.insert_run(0..0xffff_0000);
            low.insert_range(0xffff_0000..=u32::MAX);
            low.run_optimize();
            buckets.push((0, ClientSet::Roaring(Box::new(low))));
        }
        "bitmap" => {
            let mut low = RoaringBitmap::new();
            for id in (0..65_536).step_by(2) {
                low.insert(id);
            }
            buckets.reserve_exact(2036);
            for high in 0..2036 {
                buckets.push((high, ClientSet::Roaring(Box::new(low.clone()))));
            }
        }
        _ => panic!("unknown shape: {shape}"),
    }
    let ids: u64 = buckets.iter().map(|(_, low)| low.len()).sum();
    println!("{shape}: {} buckets of {} bytes, {ids} IDs", buckets.len(), size_of::<Bucket>());
    black_box(buckets);
}
