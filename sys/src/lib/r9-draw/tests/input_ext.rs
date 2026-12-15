//! Modifier-aware `/dev/draw/mousex` records, the single-source pointer reader and its fallback.

use std::cell::Cell;
use std::io;
use std::rc::Rc;

use r9_draw::geom::Point;
use r9_draw::input::{
    BUTTON_1, BUTTON_3, ExtMouseEvent, ExtMousectl, MOD_ALT, MOD_CTRL, MOD_META, MOD_SHIFT,
    MOUSE_PACKET_LEN, MOUSEX_RECORD_LEN, MOUSEX_RESET, MouseEvent, Mousectl, PointerSample,
    PointerSource, ResetCause, ScriptStep, ScriptedTransport, encode_mouse_packet,
    encode_mousex_record, msec_elapsed, parse_mouse_packet, parse_mousex_record,
};

fn ev(x: i32, y: i32, buttons: i32, msec: u32) -> MouseEvent {
    MouseEvent { xy: Point::new(x, y), buttons, msec, resized: false }
}

fn ext(event: MouseEvent, modifiers: u8, seq: u32) -> ExtMouseEvent {
    ExtMouseEvent { event, modifiers, reset: false, seq }
}

fn rec(e: &ExtMouseEvent) -> Vec<u8> {
    encode_mousex_record(e).unwrap().to_vec()
}

fn legacy(e: &MouseEvent) -> Vec<u8> {
    encode_mouse_packet(e).unwrap().to_vec()
}

fn legacy_ctl(events: &[MouseEvent]) -> Mousectl {
    let bytes: Vec<u8> = events.iter().flat_map(legacy).collect();
    Mousectl::with_transport(io::Cursor::new(bytes))
}

fn sample(event: MouseEvent, modifiers: Option<u8>, seq: Option<u32>) -> PointerSample {
    PointerSample { event, modifiers, reset: None, seq }
}

#[test]
fn ext_record_layout_is_legacy_49_then_modifier_byte_then_le_seq() {
    let e = ext(ev(140, -80, BUTTON_1 | BUTTON_3, 1150), MOD_CTRL | MOD_META, 0x0403_0201);
    let bytes = encode_mousex_record(&e).unwrap();
    assert_eq!(MOUSEX_RECORD_LEN, 54);
    assert_eq!(bytes.len(), 54);
    assert_eq!(&bytes[..MOUSE_PACKET_LEN], &encode_mouse_packet(&e.event).unwrap()[..]);
    assert_eq!(bytes[49], 0b1001);
    assert_eq!(&bytes[50..54], &[1, 2, 3, 4]);
    assert_eq!(parse_mousex_record(&bytes).unwrap(), e);
    assert_eq!((MOD_CTRL, MOD_ALT, MOD_SHIFT, MOD_META, MOUSEX_RESET), (1, 2, 4, 8, 16));
}

#[test]
fn ext_records_round_trip_every_modifier_combination_and_resize() {
    for modifiers in 0..=0x0f {
        let e = ext(ev(-12, 345, 3, u32::MAX), modifiers, u32::MAX - u32::from(modifiers));
        assert_eq!(parse_mousex_record(&rec(&e)).unwrap(), e);
        let r = ExtMouseEvent { event: MouseEvent { resized: true, ..e.event }, ..e };
        assert_eq!(parse_mousex_record(&rec(&r)).unwrap(), r);
    }
}

#[test]
fn ext_records_reject_bad_length_and_record_type() {
    let good = rec(&ext(ev(1, 2, 0, 3), 0, 9));
    assert!(parse_mousex_record(&good[..53]).is_err());
    let mut long = good.clone();
    long.push(0);
    assert!(parse_mousex_record(&long).is_err());
    assert!(parse_mousex_record(&good[..49]).is_err());
    let mut bad = good.clone();
    bad[0] = b'k';
    assert!(parse_mousex_record(&bad).is_err());
    let mut bad = good.clone();
    bad[14..26].copy_from_slice(b"not-a-number");
    assert!(parse_mousex_record(&bad).is_err());
}

#[test]
fn ext_records_reject_every_reserved_modifier_bit() {
    let good = rec(&ext(ev(1, 2, 0, 3), MOD_SHIFT, 9));
    for bit in 5..8 {
        let mut bad = good.clone();
        bad[49] |= 1 << bit;
        assert!(parse_mousex_record(&bad).is_err(), "bit {bit}");
    }
    let bad = ExtMouseEvent { modifiers: 0x10, ..ext(ev(1, 2, 0, 3), 0, 9) };
    assert!(encode_mousex_record(&bad).is_err());
}

#[test]
fn reset_record_is_m_with_zero_buttons_and_bit_4() {
    let reset = ExtMouseEvent { event: ev(5, 6, 0, 7), modifiers: 0, reset: true, seq: 8 };
    let bytes = rec(&reset);
    assert_eq!(bytes[0], b'm');
    assert_eq!(bytes[49], MOUSEX_RESET);
    assert_eq!(parse_mousex_record(&bytes).unwrap(), reset);

    let mut held = bytes.clone();
    held[25..37].copy_from_slice(&encode_mouse_packet(&ev(0, 0, 1, 0)).unwrap()[25..37]);
    assert!(parse_mousex_record(&held).is_err());
    let mut resize = bytes.clone();
    resize[0] = b'r';
    assert!(parse_mousex_record(&resize).is_err());
    let bad = ExtMouseEvent { event: ev(5, 6, BUTTON_1, 7), ..reset };
    assert!(encode_mousex_record(&bad).is_err());
}

#[test]
fn ext_reader_accumulates_a_record_split_at_every_point() {
    let a = ext(ev(10, 20, BUTTON_1, 100), MOD_ALT, 41);
    let b = ext(ev(11, 21, 0, 101), 0, 42);
    let mut bytes = rec(&a);
    bytes.extend(rec(&b));
    for split in 1..bytes.len() {
        let transport = ScriptedTransport::new([
            ScriptStep::Bytes(bytes[..split].to_vec()),
            ScriptStep::Bytes(bytes[split..].to_vec()),
        ]);
        let mut ctl = ExtMousectl::with_transport(transport);
        assert_eq!(ctl.read().unwrap(), a, "split {split}");
        assert_eq!(ctl.read().unwrap(), b, "split {split}");
        assert_eq!(ctl.read().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    }
}

#[test]
fn ext_reader_accumulates_byte_at_a_time_and_keeps_partial_across_errors() {
    let a = ext(ev(3, 4, 0, 5), MOD_CTRL, 6);
    let bytes = rec(&a);
    let mut steps: Vec<ScriptStep> =
        bytes[..30].iter().map(|b| ScriptStep::Bytes(vec![*b])).collect();
    steps.push(ScriptStep::Error(io::ErrorKind::Interrupted));
    steps.push(ScriptStep::Error(io::ErrorKind::WouldBlock));
    steps.push(ScriptStep::Bytes(bytes[30..].to_vec()));
    let mut ctl = ExtMousectl::with_transport(ScriptedTransport::new(steps));
    assert_eq!(ctl.read().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    assert_eq!(ctl.read().unwrap(), a);
}

#[test]
fn scripted_transport_honours_small_buffers_and_eof_steps() {
    let mut t = ScriptedTransport::new([
        ScriptStep::Bytes(b"abc".to_vec()),
        ScriptStep::Eof,
        ScriptStep::Bytes(b"d".to_vec()),
    ]);
    let mut buf = [0u8; 2];
    use r9_draw::input::InputTransport;
    assert_eq!(t.read(&mut buf).unwrap(), 2);
    assert_eq!(&buf, b"ab");
    assert_eq!(t.read(&mut buf).unwrap(), 1);
    assert_eq!(t.read(&mut buf).unwrap(), 0);
    assert_eq!(t.read(&mut buf).unwrap(), 1);
    assert_eq!(t.read(&mut buf).unwrap(), 0);
}

#[test]
fn pointer_source_yields_modifiers_and_handles_seq_and_msec_wrap() {
    let a = ext(ev(1, 1, BUTTON_1, u32::MAX), MOD_CTRL, u32::MAX);
    let b = ext(ev(2, 2, BUTTON_1, 0), MOD_CTRL | MOD_SHIFT, 0);
    let c = ext(ev(3, 3, 0, 1), 0, 1);
    let bytes: Vec<u8> = [a, b, c].iter().flat_map(rec).collect();
    let mut src =
        PointerSource::from_open(Ok(ScriptedTransport::new([ScriptStep::Bytes(bytes)])), || {
            panic!("fallback must not open while mousex is live")
        })
        .unwrap();
    assert!(src.modifiers_available());
    assert_eq!(src.read().unwrap(), sample(a.event, Some(MOD_CTRL), Some(u32::MAX)));
    assert_eq!(src.read().unwrap(), sample(b.event, Some(MOD_CTRL | MOD_SHIFT), Some(0)));
    assert_eq!(src.read().unwrap(), sample(c.event, Some(0), Some(1)));
    assert_eq!(msec_elapsed(a.event.msec, b.event.msec), 1);
    assert_eq!(msec_elapsed(u32::MAX - 9, 10), 20);
}

#[test]
fn pointer_source_reports_device_reset_records() {
    let a = ext(ev(1, 1, BUTTON_1, 10), 0, 5);
    let r = ExtMouseEvent { event: ev(1, 1, 0, 11), modifiers: 0, reset: true, seq: 6 };
    let bytes: Vec<u8> = [a, r].iter().flat_map(rec).collect();
    let mut src =
        PointerSource::from_open(Ok(io::Cursor::new(bytes)), || Ok(legacy_ctl(&[]))).unwrap();
    src.read().unwrap();
    let got = src.read().unwrap();
    assert_eq!(got.reset, Some(ResetCause::Device));
    assert_eq!(got.event.buttons, 0);
    assert_eq!(got.seq, Some(6));
}

#[test]
fn sequence_gap_yields_synthetic_reset_before_the_next_record() {
    for (first, next) in [(10u32, 12u32), (10, 10), (10, 9), (u32::MAX, 1)] {
        let a = ext(ev(4, 5, BUTTON_1, 100), MOD_META, first);
        let b = ext(ev(6, 7, BUTTON_1, 140), MOD_META, next);
        let bytes: Vec<u8> = [a, b].iter().flat_map(rec).collect();
        let mut src =
            PointerSource::from_open(Ok(io::Cursor::new(bytes)), || Ok(legacy_ctl(&[]))).unwrap();
        assert_eq!(src.read().unwrap().seq, Some(first));
        let cancel = src.read().unwrap();
        assert_eq!(cancel.reset, Some(ResetCause::SequenceGap), "{first}->{next}");
        assert_eq!(cancel.event, ev(4, 5, 0, 140));
        assert_eq!(cancel.modifiers, None);
        assert_eq!(cancel.seq, None);
        assert_eq!(src.read().unwrap(), sample(b.event, Some(MOD_META), Some(next)));
        assert!(src.modifiers_available());
    }
}

#[test]
fn eof_from_mousex_releases_then_falls_back_to_legacy() {
    let a = ext(ev(8, 9, BUTTON_3, 50), MOD_SHIFT, 1);
    let mut partial = rec(&a);
    partial.extend_from_slice(&rec(&ext(ev(0, 0, 0, 0), 0, 2))[..20]);
    let opened = Rc::new(Cell::new(0));
    let counter = opened.clone();
    let legacy_events = [ev(30, 40, BUTTON_1, 60), ev(31, 41, 0, 61)];
    let mut src = PointerSource::from_open(Ok(io::Cursor::new(partial)), move || {
        counter.set(counter.get() + 1);
        Ok(legacy_ctl(&legacy_events))
    })
    .unwrap();
    assert_eq!(src.read().unwrap().modifiers, Some(MOD_SHIFT));
    assert_eq!(opened.get(), 0);
    let cancel = src.read().unwrap();
    assert_eq!(cancel.event, ev(8, 9, 0, 50));
    assert_eq!(cancel.reset, Some(ResetCause::SourceLost));
    assert_eq!(cancel.modifiers, None);
    assert_eq!(opened.get(), 0, "fallback opens only after the release is delivered");
    assert!(!src.modifiers_available());
    assert_eq!(src.read().unwrap(), sample(legacy_events[0], None, None));
    assert_eq!(opened.get(), 1);
    assert_eq!(src.read().unwrap(), sample(legacy_events[1], None, None));
    assert_eq!(src.read().unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(opened.get(), 1);
}

#[test]
fn errors_and_invalid_records_from_mousex_release_then_fall_back() {
    let a = ext(ev(2, 3, BUTTON_1, 4), 0, 1);
    let mut corrupt = rec(&ext(ev(2, 3, 0, 5), 0, 2));
    corrupt[49] = 0x80;
    let cases: Vec<Vec<ScriptStep>> = vec![
        vec![ScriptStep::Bytes(rec(&a)), ScriptStep::Error(io::ErrorKind::BrokenPipe)],
        vec![ScriptStep::Bytes(rec(&a)), ScriptStep::Bytes(corrupt)],
        vec![ScriptStep::Bytes(rec(&a)), ScriptStep::Eof],
    ];
    for steps in cases {
        let mut src = PointerSource::from_open(Ok(ScriptedTransport::new(steps)), || {
            Ok(legacy_ctl(&[ev(7, 7, 0, 9)]))
        })
        .unwrap();
        src.read().unwrap();
        let cancel = src.read().unwrap();
        assert_eq!(cancel.reset, Some(ResetCause::SourceLost));
        assert_eq!(cancel.event, ev(2, 3, 0, 4));
        assert_eq!(src.read().unwrap(), sample(ev(7, 7, 0, 9), None, None));
    }
}

#[test]
fn interrupted_reads_on_mousex_are_retried_not_treated_as_loss() {
    let a = ext(ev(2, 3, BUTTON_1, 4), 0, 1);
    let bytes = rec(&a);
    let steps = vec![
        ScriptStep::Bytes(bytes[..10].to_vec()),
        ScriptStep::Error(io::ErrorKind::Interrupted),
        ScriptStep::Bytes(bytes[10..].to_vec()),
    ];
    let mut src = PointerSource::from_open(Ok(ScriptedTransport::new(steps)), || {
        panic!("Interrupted is not a loss")
    })
    .unwrap();
    assert_eq!(src.read().unwrap(), sample(a.event, Some(0), Some(1)));
}

#[test]
fn refusal_opens_legacy_immediately_with_no_modifiers() {
    for kind in
        [io::ErrorKind::NotFound, io::ErrorKind::PermissionDenied, io::ErrorKind::ResourceBusy]
    {
        let opened = Rc::new(Cell::new(false));
        let flag = opened.clone();
        let events = [ev(1, 2, BUTTON_1, 3), MouseEvent { resized: true, ..ev(0, 0, 0, 4) }];
        let mut src =
            PointerSource::from_open(Err::<io::Cursor<Vec<u8>>, _>(kind.into()), move || {
                flag.set(true);
                Ok(legacy_ctl(&events))
            })
            .unwrap();
        assert!(opened.get());
        assert!(!src.modifiers_available());
        assert_eq!(src.read().unwrap(), sample(events[0], None, None));
        assert_eq!(src.read().unwrap(), sample(events[1], None, None));
        assert_eq!(src.current(), events[1]);
    }
}

#[test]
fn refusal_with_failing_fallback_reports_the_fallback_error() {
    let result = PointerSource::from_open(
        Err::<io::Cursor<Vec<u8>>, _>(io::ErrorKind::NotFound.into()),
        || Err(io::ErrorKind::PermissionDenied.into()),
    );
    assert_eq!(result.err().unwrap().kind(), io::ErrorKind::PermissionDenied);
}

#[test]
fn failing_fallback_after_loss_is_reported_once_the_release_is_delivered() {
    let a = ext(ev(2, 3, BUTTON_1, 4), 0, 1);
    let mut src = PointerSource::from_open(Ok(io::Cursor::new(rec(&a))), || {
        Err(io::ErrorKind::NotFound.into())
    })
    .unwrap();
    src.read().unwrap();
    assert_eq!(src.read().unwrap().reset, Some(ResetCause::SourceLost));
    assert_eq!(src.read().unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(src.read().is_err());
}

#[test]
fn legacy_traces_are_unchanged_byte_for_byte() {
    let trace = [
        ev(140, 80, BUTTON_1, 1150),
        ev(141, 80, BUTTON_1 | BUTTON_3, 1151),
        MouseEvent { resized: true, ..ev(0, 0, 0, 1152) },
        ev(-3, i32::MIN, 0, u32::MAX),
    ];
    let golden: Vec<u8> = trace.iter().flat_map(legacy).collect();
    assert_eq!(golden.len(), 4 * 49);
    assert_eq!(&golden[..49], b"m        140          80           1        1150 ".as_slice());
    for (event, chunk) in trace.iter().zip(golden.chunks(49)) {
        assert_eq!(parse_mouse_packet(chunk).unwrap(), *event);
    }
    for split in 1..golden.len() {
        let mut ctl = Mousectl::with_transport(ScriptedTransport::new([
            ScriptStep::Bytes(golden[..split].to_vec()),
            ScriptStep::Bytes(golden[split..].to_vec()),
        ]));
        for event in trace {
            assert_eq!(ctl.read().unwrap(), event);
        }
    }
}
