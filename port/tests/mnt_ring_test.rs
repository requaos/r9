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
    MappedRing, RingConsumer, RingDesc, RingError, RingIo, RingProducer, RingShared, OP_FLUSH,
    OP_READ, OP_WRITE, STATUS_EINVAL,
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


struct EchoIo {
    written: Vec<u8>,
    flushed: usize,
    payload: Vec<u8>,
}

impl RingIo for EchoIo {
    fn read(&mut self, max: u32) -> Result<Vec<u8>, RingError> {
        let n = (max as usize).min(self.payload.len());
        Ok(self.payload.drain(..n).collect())
    }
    fn write(&mut self, data: &[u8]) -> Result<u32, RingError> {
        self.written.extend_from_slice(data);
        Ok(data.len() as u32)
    }
    fn flush(&mut self) -> Result<(), RingError> {
        self.flushed += 1;
        Ok(())
    }
}

#[test]
fn the_kernel_consumer_services_write_read_and_flush() {
    let shared = RingShared::new(4, 4096).expect("the ring builds");
    let producer = RingProducer::new(shared.clone());
    let consumer = RingConsumer::new(shared.clone());
    let mut io = EchoIo { written: Vec::new(), flushed: 0, payload: b"pong".to_vec() };

    producer.submit(RingDesc::request(OP_WRITE, 0, 4, 1), b"ping").expect("write");
    producer.submit(RingDesc::request(OP_READ, 16, 4, 2), b"").expect("read");
    producer.submit(RingDesc::request(OP_FLUSH, 0, 0, 3), b"").expect("flush");
    assert_eq!(consumer.service(&mut io), 3, "all three descriptors complete");
    assert_eq!(io.written, b"ping", "the write reaches the connection");
    assert_eq!(io.flushed, 1);

    let write = producer.poll().expect("write completion");
    assert_eq!((write.tag, write.status, write.len), (1, 0, 4));
    let read = producer.poll().expect("read completion");
    assert_eq!((read.tag, read.status, read.len), (2, 0, 4));
    assert_eq!(consumer.arena(&RingDesc::request(OP_READ, 16, 4, 2)), b"pong");
    let flush = producer.poll().expect("flush completion");
    assert_eq!((flush.tag, flush.status), (3, 0));
}

#[test]
fn a_connection_names_its_own_ring_directory() {
    let _guard = mesh_guard();
    port::attach::set_ring_hooks_for_test(RingHooks {
        create: || Ok(SharedId { slot: 7, generation: 9 }),
        alive: |_| true,
        release: |_| {},
    });
    let root = mesh::attach(b"").expect("the #m dir attaches");
    let conn = mesh::walk(&root, b"42").expect("the connection id walks");
    assert_eq!(conn.qid.typ, port::dat::QTDIR, "the connection is a directory");
    let ring = mesh::walk(&conn, b"ring").expect("the connection ring walks");
    assert_eq!(ring.qid.path, 4, "the ring file qid");
    assert!(
        mesh::open(&ring, OREAD).is_err(),
        "a connection with no live mount has no ring"
    );
}


static MAPPED_WORDS: Mutex<Option<Vec<(SharedId, Vec<u32>)>>> = Mutex::new(None);

fn mapped_words_read(id: SharedId, index: usize) -> Option<u32> {
    let guard = MAPPED_WORDS.lock().unwrap_or_else(|poison| poison.into_inner());
    let map = guard.as_ref()?;
    let (_, words) = map.iter().find(|(key, _)| *key == id)?;
    Some(words.get(index).copied().unwrap_or(0))
}

fn mapped_words_write(id: SharedId, index: usize, value: u32) {
    let mut guard = MAPPED_WORDS.lock().unwrap_or_else(|poison| poison.into_inner());
    let map = guard.get_or_insert_with(Vec::new);
    let (_, words) = match map.iter_mut().find(|(key, _)| *key == id) {
        Some(slot) => slot,
        None => {
            map.push((id, Vec::new()));
            map.last_mut().unwrap()
        }
    };
    if words.len() <= index {
        words.resize(index + 1, 0);
    }
    words[index] = value;
}

#[test]
fn the_mapped_ring_consumer_services_the_shared_words() {
    let _guard = mesh_guard();
    let id = SharedId { slot: 77, generation: 3 };
    port::attach::set_ring_kernel_hooks(port::attach::RingKernelHooks {
        read: mapped_words_read,
        write: mapped_words_write,
    });
    let ring = MappedRing::attach(id, 8, 8192).expect("the mapped ring initializes");
    let mut io = EchoIo { written: Vec::new(), flushed: 0, payload: b"four".to_vec() };
    ring.submit(RingDesc::request(OP_WRITE, 0, 4, 21), b"data").expect("mapped write");
    ring.submit(RingDesc::request(OP_READ, 8, 4, 22), b"").expect("mapped read");
    ring.submit(RingDesc::request(OP_FLUSH, 0, 0, 23), b"").expect("mapped flush");
    assert_eq!(ring.service(&mut io), 3, "the mapped consumer drains the queue");
    assert_eq!(io.written, b"data");
    assert_eq!(ring.poll().expect("write completion").tag, 21);
    let read = ring.poll().expect("read completion");
    assert_eq!((read.tag, read.len), (22, 4));
    assert_eq!(ring.poll().expect("flush completion").tag, 23);
}
