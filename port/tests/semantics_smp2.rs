//! The two-CPU semantics suite (plan 06-11): the live `9P2000.aead`
//! loopback, the union coordinator, the three-reader lease and the SPSC
//! ring run under two host threads against shared state.  The aarch64
//! `-smp 2` gate (`smp-stress-r9`) covers the same semantics on the real
//! two-CPU kernel; this is the host-observable half.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Once};

use ds::tpht::store::BoxedStore;
use port::aead_loop;
use port::dat::Qid;
use port::lease::LeaseTable;
use port::ring::{
    RingConsumer, RingDesc, RingProducer, RingShared, OP_WRITE,
};
use port::union::{ProbeAnswer, UnionLayer, UnionProbe, UnionTable};

fn expected_byte(file: usize, off: usize) -> u8 {
    (file as u8)
        .wrapping_mul(37)
        .wrapping_add((off as u8).wrapping_mul(3))
        .wrapping_add(1)
}

static LOOPBACK: Once = Once::new();
static USER_HOOKS: Once = Once::new();

#[test]
fn two_cpu_semantics_gate() {
    USER_HOOKS.call_once(|| {
        port::devcons::set_user_hooks(port::devcons::UserHooks {
            current: || b"glenda".to_vec(),
            set: |_| {},
        });
    });
    port::devmnt::set_contention_hook_for_test(|| std::thread::yield_now());
    LOOPBACK.call_once(|| {
        assert!(aead_loop::maybe_start_from_cmdline("aeadloop=1"));
    });
    let root = aead_loop::attach_root(b"").expect("the loopback #M root");
    let mnt = root.mnt_session().expect("the root is a mounted chan");
    let root_fid = root.mnt_fid_value().expect("the root carries a fid");

    // The loopback's data path and the union coordinator run concurrently:
    // the live session's reader-token model allows one wire reader, while
    // the union table is lock-free per resolution.
    std::thread::scope(|scope| {
        let mnt = Arc::clone(&mnt);
        scope.spawn(move || {
            for file in 0..8 {
                let name = format!("data{file}");
                let (fid, _) = mnt.walk(root_fid, name.as_bytes()).expect("walk data file");
                for _ in 0..64 {
                    let got = mnt.read(fid, 0, 4096).expect("read data file");
                    assert_eq!(got.len(), 4096);
                    assert_eq!(got[0], expected_byte(file, 0));
                    assert_eq!(got[4095], expected_byte(file, 4095));
                }
                mnt.clunk(fid).expect("clunk the walked fid");
            }
        });
        scope.spawn(|| {
            let layers = vec![
                UnionLayer::new(b"local", 2, false, false),
                UnionLayer::new(b"remote", 3, false, true),
            ];
            let table =
                UnionTable::<BoxedStore<4>>::new(layers, 64).expect("the union table builds");
            let mut probe = CachedProbeInner { answers: 0 };
            for index in 0..64 {
                let name = format!("parallel-{index}");
                table
                    .resolve(7, name.as_bytes(), &mut probe, 0)
                    .expect("the parallel union resolves");
            }
        });
    });

    // The union coordinator: distinct names on two threads, cached routes.
    let layers = vec![
        UnionLayer::new(b"local", 2, false, false),
        UnionLayer::new(b"remote", 3, false, soft()),
    ];
    let table = Arc::new(
        UnionTable::<BoxedStore<4>>::new(layers, 64).expect("the union table builds"),
    );
    let probes = Arc::new(AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for thread in 0..2 {
            let table = Arc::clone(&table);
            let probes = Arc::clone(&probes);
            scope.spawn(move || {
                struct Probe {
                    probes: Arc<AtomicUsize>,
                }
                impl UnionProbe for Probe {
                    fn probe(
                        &mut self,
                        _name: &[u8],
                        layers: &[usize],
                        _deadline_ms: u64,
                    ) -> Vec<ProbeAnswer> {
                        self.probes.fetch_add(1, Ordering::Relaxed);
                        layers
                            .iter()
                            .map(|&layer| ProbeAnswer {
                                layer,
                                result: Ok(Qid {
                                    path: 0x1000 + layer as u64,
                                    vers: 0,
                                    typ: 0,
                                }),
                            })
                            .collect()
                    }
                }
                let mut probe = Probe { probes };
                for index in 0..128 {
                    let name = format!("u{thread}-{index}");
                    assert!(
                        table.resolve(7, name.as_bytes(), &mut probe, 0).is_ok(),
                        "the union resolves on both threads"
                    );
                }
            });
        }
    });
    assert_eq!(probes.load(Ordering::Relaxed), 256, "every cold name probed once");
    let mut cached = CachedProbe { answers: 0 };
    assert!(
        table.resolve(7, b"u0-0", &mut cached, 0).is_ok(),
        "the cached route still answers"
    );
    assert_eq!(cached.answers, 0, "a cached route skips the probe");

    // Three readers, then a writer's revoke: every reader is named and the
    // last ack grants exclusive access.
    let leases = LeaseTable::<BoxedStore<8>>::new(64).expect("the lease table builds");
    let qid = 0x2000;
    for client in 1..=3 {
        leases.acquire_read(qid, client, 0).expect("a reader joins");
    }
    let plan = leases
        .upgrade_write(qid, 4, 0)
        .expect("the writer starts the revoke")
        .expect("three readers must be revoked");
    assert_eq!(plan.clients.len(), 3);
    for client in 1..=3 {
        let granted = leases.on_revoke_ack(qid, client).expect("ack the revoke");
        if client < 3 {
            assert!(!granted, "the writer waits for every reader");
        }
    }
    assert_eq!(
        leases.record(qid).expect("the record survives").state(),
        port::lease::LeaseState::Exclusive,
        "the writer owns the lease after the last ack"
    );

    // The SPSC ring: one producer thread, one consumer thread, 128 tags.
    let shared = RingShared::new(256, 65536).expect("the ring builds");
    let producer = RingProducer::new(Arc::clone(&shared));
    let consumer = RingConsumer::new(shared);
    std::thread::scope(|scope| {
        let producer = &producer;
        let consumer = &consumer;
        scope.spawn(move || {
            for tag in 0..128u32 {
                let desc = RingDesc::request(OP_WRITE, 0, 4, tag);
                loop {
                    match producer.submit(desc, &tag.to_le_bytes()) {
                        Ok(_) => break,
                        Err(port::ring::RingError::Full) => core::hint::spin_loop(),
                        Err(err) => panic!("ring submit: {err:?}"),
                    }
                }
            }
        });
        let mut seen = 0u32;
        while seen < 128 {
            if let Some((desc, _)) = consumer.poll() {
                assert_eq!(desc.tag, seen);
                seen += 1;
            } else {
                core::hint::spin_loop();
            }
        }
        assert_eq!(seen, 128, "no descriptor was lost");
    });
}

fn soft() -> bool {
    true
}

struct CachedProbeInner {
    answers: usize,
}

impl UnionProbe for CachedProbeInner {
    fn probe(&mut self, _name: &[u8], layers: &[usize], _deadline_ms: u64) -> Vec<ProbeAnswer> {
        self.answers += 1;
        layers
            .iter()
            .map(|&layer| ProbeAnswer {
                layer,
                result: Ok(Qid { path: 0x2000 + layer as u64, vers: 0, typ: 0 }),
            })
            .collect()
    }
}

struct CachedProbe {
    answers: usize,
}

impl UnionProbe for CachedProbe {
    fn probe(&mut self, _name: &[u8], _layers: &[usize], _deadline_ms: u64) -> Vec<ProbeAnswer> {
        self.answers += 1;
        Vec::new()
    }
}
