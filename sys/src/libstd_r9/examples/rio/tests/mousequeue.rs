//! Host tests: the shared bounded per-window mouse record queue policy.

use r9_draw::geom::Point;
use r9_draw::input::{MOUSE_PACKET_LEN, MouseEvent, parse_mouse_packet};
use rio::mousequeue::{MOUSE_QUEUE_CAPACITY, MouseQueue, PushOutcome, RELEASE_RESERVE};

fn m(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false }
}

fn r(w: i32, h: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(w, h), buttons: 0, msec, resized: true }
}

fn drain(q: &mut MouseQueue, reader: u64) -> Vec<MouseEvent> {
    let mut out = Vec::new();
    loop {
        let rec = q.read(reader, MOUSE_PACKET_LEN);
        if rec.is_empty() {
            return out;
        }
        out.push(parse_mouse_packet(&rec).unwrap());
    }
}

fn buttons(evs: &[MouseEvent]) -> Vec<i32> {
    evs.iter().map(|e| e.buttons).collect()
}

#[test]
fn irregular_short_reads_never_duplicate_or_cross_records() {
    let mut q = MouseQueue::new();
    let evs: Vec<MouseEvent> = (0..5).map(|i| m(i, -i, i % 2, i as u32)).collect();
    let mut expect = Vec::new();
    for ev in &evs {
        q.push(ev);
        expect.extend_from_slice(&ev.encode_49b());
    }
    let mut got = Vec::new();
    for count in [1usize, 7, 48, 49, 50, 97, 97, 97, 97] {
        let chunk = q.read(9, count);
        assert!(chunk.len() <= count);
        assert!(got.len() % MOUSE_PACKET_LEN + chunk.len() <= MOUSE_PACKET_LEN);
        got.extend_from_slice(&chunk);
    }
    assert_eq!(got, expect);
    assert!(q.read(9, 49).is_empty());
    assert!(q.read(9, 0).is_empty());
}

#[test]
fn consecutive_motion_with_same_held_state_coalesces() {
    let mut q = MouseQueue::new();
    assert_eq!(q.push(&m(0, 0, 0, 0)), PushOutcome::Queued);
    assert_eq!(q.push(&m(1, 1, 0, 1)), PushOutcome::Coalesced);
    assert_eq!(q.push(&m(2, 2, 1, 2)), PushOutcome::Queued);
    assert_eq!(q.push(&m(3, 3, 1, 3)), PushOutcome::Queued);
    assert_eq!(q.push(&m(4, 4, 1, 4)), PushOutcome::Coalesced);
    assert_eq!(drain(&mut q, 1), vec![m(1, 1, 0, 1), m(2, 2, 1, 2), m(4, 4, 1, 4)]);
}

#[test]
fn edges_releases_and_resizes_are_never_coalesced() {
    let mut q = MouseQueue::new();
    for ev in [m(0, 0, 1, 0), m(0, 0, 3, 1), m(0, 0, 1, 2), m(0, 0, 0, 3), r(640, 480, 4), r(800, 600, 5)]
    {
        assert_eq!(q.push(&ev), PushOutcome::Queued);
    }
    let got = drain(&mut q, 1);
    assert_eq!(buttons(&got), vec![1, 3, 1, 0, 0, 0]);
    assert_eq!(got[4], r(640, 480, 4));
    assert_eq!(got[5], r(800, 600, 5));
}

#[test]
fn wheel_pulses_and_their_restores_are_preserved() {
    let mut q = MouseQueue::new();
    for ev in [m(5, 5, 0, 0), m(5, 5, 8, 1), m(5, 5, 0, 2), m(5, 5, 8, 3), m(5, 5, 0, 4)] {
        q.push(&ev);
    }
    q.push(&m(6, 6, 1, 5));
    q.push(&m(6, 6, 1 | 16, 6));
    q.push(&m(6, 6, 1, 7));
    q.push(&m(7, 7, 1, 8));
    assert_eq!(buttons(&drain(&mut q, 1)), vec![0, 8, 0, 8, 0, 1, 17, 1, 1]);
}

#[test]
fn resize_extent_is_not_pointer_motion() {
    let mut q = MouseQueue::new();
    q.push(&m(5, 6, 1, 0));
    q.push(&r(1024, 768, 1));
    while q.push(&m(5, 6, 3, 2)) != PushOutcome::Reset {
        q.push(&m(5, 6, 1, 2));
    }
    let got = drain(&mut q, 1);
    assert_eq!(got[0].xy, Point::new(5, 6));
    assert_eq!(got[0].buttons, 0);
    assert!(!got[0].resized);
    assert_eq!(got[1], r(1024, 768, 1));
}

#[test]
fn release_is_admitted_from_reserve() {
    let mut q = MouseQueue::new();
    let limit = MOUSE_QUEUE_CAPACITY - RELEASE_RESERVE;
    for i in 0..limit - 1 {
        assert_eq!(q.push(&m(0, 0, if i % 2 == 0 { 1 } else { 0 }, i as u32)), PushOutcome::Queued);
    }
    assert_eq!(q.push(&m(1, 1, 1, 900)), PushOutcome::Queued);
    assert_eq!(q.len(), limit);
    assert_eq!(q.push(&m(1, 1, 3, 901)), PushOutcome::Reset);
    let mut q = MouseQueue::new();
    for i in 0..limit - 1 {
        q.push(&m(0, 0, if i % 2 == 0 { 1 } else { 0 }, i as u32));
    }
    q.push(&m(1, 1, 1, 900));
    assert_eq!(q.push(&m(1, 1, 0, 901)), PushOutcome::Queued);
    assert_eq!(q.len(), limit + 1);
    let got = drain(&mut q, 1);
    assert_eq!(got.last().unwrap().buttons, 0);
    assert!(!q.is_suppressed());
}

#[test]
fn saturation_resets_to_neutral_plus_latest_resize_and_waits_for_neutral() {
    let mut q = MouseQueue::new();
    q.push(&r(640, 480, 0));
    q.push(&r(320, 240, 1));
    let mut reset = false;
    for i in 0..300 {
        if q.push(&m(7, 8, if i % 2 == 0 { 4 } else { 5 }, 10 + i)) == PushOutcome::Reset {
            reset = true;
        }
    }
    assert!(reset);
    assert!(q.is_suppressed());
    assert_eq!(q.push(&m(9, 9, 4, 500)), PushOutcome::Suppressed);
    let got = drain(&mut q, 1);
    assert_eq!(got.len(), 2);
    assert_eq!((got[0].xy, got[0].buttons, got[0].resized), (Point::new(7, 8), 0, false));
    assert_eq!(got[1], r(320, 240, 1));
    assert_eq!(q.push(&m(9, 9, 0, 501)), PushOutcome::Queued);
    assert!(!q.is_suppressed());
    assert_eq!(q.push(&m(9, 9, 4, 502)), PushOutcome::Queued);
    assert_eq!(buttons(&drain(&mut q, 1)), vec![0, 4]);
}

#[test]
fn saturation_finishes_an_in_progress_partial_record() {
    let mut q = MouseQueue::new();
    let first = m(1, 2, 1, 3);
    q.push(&first);
    let head = q.read(4, 10);
    let mut i = 0;
    while q.push(&m(1, 2, if i % 2 == 0 { 0 } else { 1 }, i)) != PushOutcome::Reset {
        i += 1;
    }
    let mut rec = head;
    rec.extend(q.read(4, 97));
    assert_eq!(rec, first.encode_49b().to_vec());
    let rest = drain(&mut q, 4);
    assert_eq!(rest[0].buttons, 0);
    assert!(rest.len() <= 2);
}

#[test]
fn partial_records_belong_to_their_reader() {
    let mut q = MouseQueue::new();
    let a = m(1, 1, 1, 1);
    let b = m(1, 1, 0, 2);
    q.push(&a);
    q.push(&b);
    assert_eq!(q.read(1, 10), a.encode_49b()[..10].to_vec());
    assert!(q.has_data_for(1));
    assert!(q.has_data_for(2));
    assert_eq!(q.read(2, 49), b.encode_49b().to_vec());
    assert!(!q.has_data_for(2));
    assert_eq!(q.read(1, 49), a.encode_49b()[10..].to_vec());
    assert!(!q.has_data_for(1));
}

#[test]
fn closing_a_reader_drops_only_its_partial() {
    let mut q = MouseQueue::new();
    q.push(&m(1, 1, 1, 1));
    q.push(&m(2, 2, 0, 2));
    let _ = q.read(1, 5);
    q.close_reader(1);
    assert_eq!(q.read(2, 49), m(2, 2, 0, 2).encode_49b().to_vec());
    assert!(q.read(1, 49).is_empty());
}

#[test]
fn clear_starts_clean_and_suppresses_a_held_producer() {
    let mut q = MouseQueue::new();
    q.push(&m(1, 1, 1, 1));
    let _ = q.read(1, 3);
    q.observe(&m(2, 2, 1, 2));
    q.clear();
    assert!(q.is_empty());
    assert!(!q.has_data_for(1));
    assert!(q.is_suppressed());
    assert_eq!(q.push(&m(3, 3, 1, 3)), PushOutcome::Suppressed);
    assert_eq!(q.push(&m(4, 4, 0, 4)), PushOutcome::Queued);
    assert_eq!(drain(&mut q, 1), vec![m(4, 4, 0, 4)]);
}

#[test]
fn capacity_is_never_exceeded() {
    let mut q = MouseQueue::new();
    for i in 0..10_000u32 {
        let b = [0, 1, 3, 1, 0, 8, 0, 4, 0, 16, 0][(i % 11) as usize];
        if i % 97 == 0 {
            q.push(&r(100 + i as i32, 100, i));
        } else {
            q.push(&m(i as i32, 0, b, i));
        }
        assert!(q.len() <= MOUSE_QUEUE_CAPACITY);
    }
}
