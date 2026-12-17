//! Which mount points carry a union route cache: every bind rebuilds the
//! cache of every point with two or more members, an RFNAMEG copy starts
//! with none, and an unmount of one member rebuilds only that point.  The
//! table walks only its unions to do this; this pins that nothing else moved.

use std::collections::BTreeMap;
use std::sync::Arc;

use port::dat::{Chan, Qid, DEV_ENV, DEV_ROOT};
use port::pgrp::{Pgrp, MAFTER, MBEFORE, MREPL};

fn install_union_factory() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        port::pgrp::set_union_hooks(|layers| {
            let layers = layers
                .iter()
                .map(|(priority, soft)| port::union::UnionLayer::new(b"", *priority, false, *soft))
                .collect();
            port::union::UnionTable::<ds::tpht::store::BoxedStore<4>>::new(layers, 32)
                .ok()
                .map(|table| Arc::new(table) as Arc<dyn port::union::UnionResolver>)
        });
    });
}

fn dir(dev: usize, path: u64) -> Chan {
    let mut c = Chan::new(dev, Qid { path, vers: 0, typ: 0x80 }, 0);
    c.path = format!("/d{path}").into_bytes();
    c
}

fn point(k: u64) -> Chan {
    dir(DEV_ROOT, 10_000 + k)
}

fn len_at(pg: &Pgrp, k: u64) -> usize {
    pg.chain_at(&point(k)).map_or(0, <[_]>::len)
}

#[test]
fn route_caches_follow_the_full_rebuild_rule() {
    install_union_factory();
    const POINTS: u64 = 48;
    let mut rng = 0x2545_F491_4F6C_DD1Du64;
    let mut next = move |n: u64| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng % n
    };
    let mut pg = Pgrp::new();
    let mut cached: BTreeMap<u64, bool> = BTreeMap::new();
    let mut sources = 0u64;
    for step in 0..1500 {
        match next(10) {
            0..=5 => {
                sources += 1;
                let order = [MREPL, MBEFORE, MAFTER][next(3) as usize];
                pg.bind(dir(DEV_ENV, sources), &point(next(POINTS)), order).unwrap();
                for k in 0..POINTS {
                    cached.insert(k, len_at(&pg, k) >= 2);
                }
            }
            6 => {
                let k = next(POINTS);
                if pg.unmount(&point(k), None, None).is_ok() {
                    cached.insert(k, false);
                }
            }
            7 | 8 => {
                let k = next(POINTS);
                let named = dir(DEV_ENV, 1 + next(sources.max(1)));
                if pg.unmount(&point(k), Some(&named), None).is_ok() {
                    cached.insert(k, len_at(&pg, k) >= 2);
                }
            }
            _ => {
                pg = pg.deep_copy();
                cached.values_mut().for_each(|c| *c = false);
            }
        }
        for k in 0..POINTS {
            let want = cached.get(&k).copied().unwrap_or(false);
            assert_eq!(pg.union_snapshot(&point(k)).is_some(), want, "step {step}: cache at /d{}", 10_000 + k);
        }
    }
}
