//! `#M` healthy-replica and ring pins (DIST-08, DIST-12; plan 06-11).
//!
//! The ring pins exercise the exact header/descriptor words and bounds
//! checks over the safe heap-backed shared state; the live `segattach`
//! mapping substitutes the same words.

use std::sync::{Mutex, MutexGuard};

use port::attach::{RingHooks, SharedId};
use port::dat::OREAD;
use port::mesh;
use port::ring::{
    RingConsumer, RingDesc, RingError, RingProducer, RingShared, OP_READ, OP_WRITE,
    STATUS_EINVAL,
};

fn mesh_guard() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

#[test]
fn healthy_replicas_transition_and_the_file_shows_the_bitmap() {
    let _guard = mesh_guard();
    mesh::mark_health(1001, true);
    mesh::mark_health(1003, true);
    assert!(mesh::healthy_contains(1001));
    assert!(mesh::healthy_contains(1003));
    let generation = mesh::healthy_generation();
    assert!(mesh::mark_health(1001, false), "a transition returns true");
    assert!(!mesh::healthy_contains(1001));
    assert!(mesh::healthy_generation() > generation, "the view invalidates");
    assert!(!mesh::mark_health(1001, false), "a repeat is not a transition");

    let root = mesh::attach(b"").expect("the #m dir attaches");
    let file = mesh::walk(&root, b"healthy_replicas").expect("the bitmap walks");
    let mut mut_file = mesh::open(&file, OREAD).expect("the bitmap opens");
    let mut buf = [0u8; 256];
    let n = mesh::read(&mut mut_file, &mut buf, 0).expect("the bitmap reads") as usize;
    let text = core::str::from_utf8(&buf[..n]).expect("utf-8");
    assert!(text.starts_with("# gen="), "the view carries its generation");
    assert!(text.lines().any(|line| line == "1003"), "the healthy id is listed");
    assert!(!text.lines().any(|line| line == "1001"), "the down id is gone");
}

#[test]
fn ring_submission_and_completion_round_trip() {
    let shared = RingShared::new(8, 8192).expect("the ring builds");
    assert_eq!(shared.entries(), 8);
    assert_eq!(shared.data_off() % 4096, 0);
    let producer = RingProducer::new(shared.clone());
    let consumer = RingConsumer::new(shared.clone());

    let request = RingDesc::request(OP_WRITE, 0, 5, 7);
    producer.submit(request, b"hello").expect("the write submits");
    let (desc, data) = consumer.poll().expect("the kernel consumes");
    assert_eq!(desc.tag, 7);
    assert_eq!(desc.opcode, OP_WRITE);
    assert!(data.is_empty(), "a write carries no read payload");
    assert_eq!(consumer.arena(&desc), b"hello", "the arena holds the payload");
    let completion = producer.poll().expect("the user reaps");
    assert_eq!((completion.tag, completion.status), (7, 0));

    let read = RingDesc::request(OP_READ, 0, 5, 8);
    producer.submit(read, b"").expect("the read submits");
    let (_, data) = consumer.poll().expect("the read consumes");
    assert_eq!(data, b"hello", "the read returns the arena bytes");
    let completion = producer.poll().expect("the read completion");
    assert_eq!((completion.tag, completion.status), (8, 0));
}

#[test]
fn ring_rejects_out_of_bounds_and_mismatched_descriptors() {
    let shared = RingShared::new(4, 4096).expect("the ring builds");
    let producer = RingProducer::new(shared.clone());
    let consumer = RingConsumer::new(shared.clone());

    let bad = RingDesc::request(OP_WRITE, 4092, 8, 9);
    shared.inject_desc_for_test(&bad);
    let _ = consumer.poll().expect("the bad descriptor completes");
    let completion = producer.poll().expect("the error completion");
    assert_eq!(completion.tag, 9);
    assert_eq!(completion.status, STATUS_EINVAL, "an out-of-bounds range is EINVAL");

    assert_eq!(
        producer.submit(RingDesc::request(OP_WRITE, 0, 4, 10), b"hi"),
        Err(RingError::Invalid),
        "the payload must match the descriptor length"
    );
    assert_eq!(
        producer.submit(RingDesc::request(9, 0, 0, 11), b""),
        Err(RingError::Invalid),
        "an unknown opcode is refused"
    );
}

#[test]
fn ring_full_empty_and_wrap_boundaries() {
    let shared = RingShared::new(2, 4096).expect("the ring builds");
    let producer = RingProducer::new(shared.clone());
    let consumer = RingConsumer::new(shared.clone());
    assert!(consumer.poll().is_none(), "a fresh ring is empty");
    producer.submit(RingDesc::request(OP_WRITE, 0, 1, 1), b"a").expect("one");
    producer.submit(RingDesc::request(OP_WRITE, 4, 1, 2), b"b").expect("two");
    assert_eq!(
        producer.submit(RingDesc::request(OP_WRITE, 8, 1, 3), b"c"),
        Err(RingError::Full),
        "the queue is full"
    );
    let first = consumer.poll().expect("first");
    let second = consumer.poll().expect("second");
    assert_eq!((first.0.tag, second.0.tag), (1, 2));
    producer.poll().expect("first completion");
    producer.poll().expect("second completion");
    producer.submit(RingDesc::request(OP_WRITE, 8, 1, 3), b"c").expect("wrap one");
    producer.submit(RingDesc::request(OP_WRITE, 12, 1, 4), b"d").expect("wrap two");
    let third = consumer.poll().expect("wrapped third");
    assert_eq!(third.0.tag, 3);
}

#[test]
fn ring_hangup_refuses_new_submissions() {
    let shared = RingShared::new(2, 4096).expect("the ring builds");
    let producer = RingProducer::new(shared.clone());
    shared.set_flags(port::ring::RING_ENABLED | port::ring::RING_HUNGUP);
    assert_eq!(
        producer.submit(RingDesc::request(OP_WRITE, 0, 0, 1), b""),
        Err(RingError::Hungup)
    );
}


#[test]
fn the_mesh_ring_file_names_a_file_backed_segment() {
    let _guard = mesh_guard();
    port::attach::set_ring_hooks_for_test(RingHooks {
        create: || Ok(SharedId { slot: 1, generation: 1 }),
        alive: |_| true,
        release: |_| {},
    });
    let root = mesh::attach(b"").expect("the #m dir attaches");
    let file = mesh::walk(&root, b"ring").expect("the ring file walks");
    let opened = mesh::open(&file, OREAD).expect("the ring file opens");
    assert_eq!(
        opened.ring_segment(),
        Some(SharedId { slot: 1, generation: 1 }),
        "the fd carries the file-backed segment for segattach_fd"
    );
}
