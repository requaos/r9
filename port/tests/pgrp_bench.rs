use std::hint::black_box;
use std::time::Instant;

use port::dat::{Chan, Qid, DEV_ENV, DEV_ROOT};
use port::pgrp::{self, Pgrp};

fn dir(dev: usize, path: u64, name: &[u8]) -> Chan {
    let mut c = Chan::new(dev, Qid { path, vers: 0, typ: 0x80 }, 0);
    c.path = name.to_vec();
    c
}

fn point(i: u64) -> Chan {
    dir(DEV_ROOT, 1000 + i * 37, format!("/p{i}").as_bytes())
}

#[test]
#[ignore]
fn bench_mount_table() {
    println!(
        "size_of Pgrp={} Chan={} MountEntry={}",
        size_of::<Pgrp>(),
        size_of::<Chan>(),
        size_of::<port::dat::MountEntry>()
    );
    for n in [8u64, 16, 32, 64, 128, 256, 512] {
        let mut pg = Pgrp::new();
        let t = Instant::now();
        for i in 0..n {
            pg.bind(dir(DEV_ENV, i, b""), &point(i), pgrp::MBEFORE).unwrap();
        }
        let build = t.elapsed().as_nanos() as f64 / n as f64;
        let probes: Vec<Chan> = (0..n).map(point).collect();
        let misses: Vec<Chan> = (0..n).map(|i| dir(DEV_ROOT, 900_000 + i, b"/x")).collect();
        let rounds = (200_000 / n).max(10);
        let t = Instant::now();
        for _ in 0..rounds {
            for p in &probes {
                black_box(pg.chain_at(black_box(p)));
            }
        }
        let hit = t.elapsed().as_nanos() as f64 / (rounds * n) as f64;
        let t = Instant::now();
        for _ in 0..rounds {
            for p in &misses {
                black_box(pg.chain_at(black_box(p)));
            }
        }
        let miss = t.elapsed().as_nanos() as f64 / (rounds * n) as f64;
        let copies = (20_000 / n).max(5);
        let t = Instant::now();
        for _ in 0..copies {
            black_box(pg.deep_copy());
        }
        let copy = t.elapsed().as_nanos() as f64 / copies as f64;
        let t = Instant::now();
        for _ in 0..copies {
            black_box(pg.ns_text(b"/"));
        }
        let ns = t.elapsed().as_nanos() as f64 / copies as f64;
        println!(
            "n={n:4} bind/op={build:8.0}ns hit={hit:6.1}ns miss={miss:6.1}ns copy={:8.1}us ns_text={:8.1}us",
            copy / 1000.0,
            ns / 1000.0
        );
    }
}

#[test]
#[ignore]
fn bench_mount_table_at_scale() {
    for n in [1_000u64, 10_000, 100_000] {
        let mut pg = Pgrp::new();
        let mut worst = 0u128;
        let t = Instant::now();
        for i in 0..n {
            let one = Instant::now();
            pg.bind(dir(DEV_ENV, i, b""), &point(i), pgrp::MREPL).unwrap();
            worst = worst.max(one.elapsed().as_nanos());
        }
        let build = t.elapsed().as_nanos() as f64 / n as f64;
        let probes: Vec<Chan> = (0..n).map(point).collect();
        let misses: Vec<Chan> = (0..n).map(|i| dir(DEV_ROOT, 9_000_000 + i, b"/x")).collect();
        let rounds = (2_000_000 / n).max(3);
        let t = Instant::now();
        for _ in 0..rounds {
            for p in &probes {
                black_box(pg.chain_at(black_box(p)));
            }
        }
        let hit = t.elapsed().as_nanos() as f64 / (rounds * n) as f64;
        let t = Instant::now();
        for _ in 0..rounds {
            for p in &misses {
                black_box(pg.chain_at(black_box(p)));
            }
        }
        let miss = t.elapsed().as_nanos() as f64 / (rounds * n) as f64;
        println!(
            "n={n:6} buckets={:6} bind/op={build:6.0}ns worst bind={:8.1}us hit={hit:6.1}ns miss={miss:6.1}ns",
            pg.mount_buckets(),
            worst as f64 / 1000.0
        );
    }
}
