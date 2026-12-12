use r9_waybridge::wl_wire::{
    self, Arg, ArgType, Event, Fixed, Interface, Message, WireError, button_state, key_state,
    shm_format,
};

#[test]
fn header_packs_size_and_opcode_in_one_word() {
    let frame = wl_wire::encode_request(7, Interface::WlSurface, 6, &[]).unwrap();
    assert_eq!(frame, vec![7, 0, 0, 0, 6, 0, 8, 0]);
    let (raw, consumed) = wl_wire::parse_frame(&frame).unwrap();
    assert_eq!(consumed, 8);
    assert_eq!(raw.object_id, 7);
    assert_eq!(raw.opcode, 6);
    assert!(raw.payload.is_empty());
}

#[test]
fn strings_are_nul_terminated_and_four_byte_aligned() {
    let frame = wl_wire::encode_request(
        9,
        Interface::XdgToplevel,
        2,
        &[Arg::String(String::from("Firefox"))],
    )
    .unwrap();
    assert_eq!(frame.len(), 20);
    assert_eq!(u16::from_le_bytes([frame[6], frame[7]]), 20);
    let (_, args) = wl_wire::decode_request(&frame, Interface::XdgToplevel, 2).unwrap();
    assert_eq!(args, vec![Arg::String(String::from("Firefox"))]);

    let frame =
        wl_wire::encode_request(9, Interface::XdgToplevel, 2, &[Arg::String(String::from("Way"))])
            .unwrap();
    assert_eq!(frame.len(), 16);
    let (_, args) = wl_wire::decode_request(&frame, Interface::XdgToplevel, 2).unwrap();
    assert_eq!(args, vec![Arg::String(String::from("Way"))]);
}

#[test]
fn fixed_point_round_trips_through_pointer_events() {
    let event = Event::PointerEnter {
        pointer: 14,
        serial: 3,
        surface: 7,
        x: Fixed::from_f64(12.5),
        y: Fixed::from_int(-2),
    };
    let frame = event.encode().unwrap();
    assert_eq!(frame.len(), 24);
    let (object, args) = wl_wire::parse_frame(&frame)
        .map(|(raw, _)| raw)
        .map(|raw| {
            (
                raw.object_id,
                wl_wire::decode_args(
                    raw.payload,
                    &[ArgType::Uint, ArgType::Object, ArgType::Fixed, ArgType::Fixed],
                )
                .unwrap(),
            )
        })
        .unwrap();
    assert_eq!(object, 14);
    assert_eq!(args[0], Arg::Uint(3));
    assert_eq!(args[1], Arg::Object(7));
    assert_eq!(args[2], Arg::Fixed(Fixed::from_f64(12.5)));
    assert_eq!(args[3], Arg::Fixed(Fixed::from_int(-2)));

    let frame =
        Event::PointerMotion { pointer: 14, time: 9, x: Fixed::ZERO, y: Fixed::from_int(5) }
            .encode()
            .unwrap();
    let (raw, _) = wl_wire::parse_frame(&frame).unwrap();
    let args = wl_wire::decode_args(raw.payload, &[ArgType::Uint, ArgType::Fixed, ArgType::Fixed])
        .unwrap();
    assert_eq!(args, vec![Arg::Uint(9), Arg::Fixed(Fixed::ZERO), Arg::Fixed(Fixed::from_int(5))]);
}

#[test]
fn arrays_carry_toplevel_states() {
    let event = Event::ToplevelConfigure { toplevel: 9, width: 800, height: 600, states: vec![4] };
    let frame = event.encode().unwrap();
    let (raw, _) = wl_wire::parse_frame(&frame).unwrap();
    let args =
        wl_wire::decode_args(raw.payload, &[ArgType::Int, ArgType::Int, ArgType::Array]).unwrap();
    assert_eq!(args[0], Arg::Int(800));
    assert_eq!(args[1], Arg::Int(600));
    assert_eq!(args[2], Arg::Array(vec![4, 0, 0, 0]));
}

#[test]
fn keyboard_key_event_layout() {
    let frame = Event::KeyboardKey {
        keyboard: 15,
        serial: 8,
        time: 1000,
        key: 16,
        state: key_state::PRESSED,
    }
    .encode()
    .unwrap();
    assert_eq!(frame.len(), 24);
    let (raw, _) = wl_wire::parse_frame(&frame).unwrap();
    assert_eq!(raw.object_id, 15);
    assert_eq!(raw.opcode, 3);
    let args = wl_wire::decode_args(raw.payload, &[ArgType::Uint; 4]).unwrap();
    assert_eq!(args, vec![Arg::Uint(8), Arg::Uint(1000), Arg::Uint(16), Arg::Uint(1)]);
    assert_eq!(button_state::PRESSED, 1);
}

#[test]
fn fd_arguments_occupy_zero_wire_bytes() {
    let frame = wl_wire::encode_request(
        6,
        Interface::WlShm,
        0,
        &[Arg::NewId(10), Arg::Fd(0), Arg::Int(120_000)],
    )
    .unwrap();
    assert_eq!(frame.len(), 16);
    let (_, args) = wl_wire::decode_request(&frame, Interface::WlShm, 0).unwrap();
    assert_eq!(args[0], Arg::NewId(10));
    assert_eq!(args[1], Arg::Fd(0));
    assert_eq!(args[2], Arg::Int(120_000));
}

#[test]
fn stream_decoder_leaves_following_frames() {
    let first = wl_wire::encode_request(1, Interface::WlDisplay, 0, &[Arg::NewId(2)]).unwrap();
    let second = wl_wire::encode_request(7, Interface::WlSurface, 6, &[]).unwrap();
    let mut stream = first.clone();
    stream.extend_from_slice(&second);
    assert_eq!(wl_wire::frame_size(&stream).unwrap(), Some(first.len()));
    let (raw, consumed) = wl_wire::parse_frame(&stream).unwrap();
    assert_eq!(consumed, first.len());
    assert_eq!(raw.object_id, 1);
    let (raw, consumed) = wl_wire::parse_frame(&stream[consumed..]).unwrap();
    assert_eq!(raw.object_id, 7);
    assert_eq!(consumed, second.len());
}

#[test]
fn truncated_input_is_reported_not_panicked() {
    assert_eq!(wl_wire::frame_size(&[]).unwrap(), None);
    for len in 0..8 {
        let bytes = vec![0u8; len];
        assert_eq!(wl_wire::frame_size(&bytes).unwrap(), None);
        assert!(matches!(wl_wire::parse_frame(&bytes), Err(WireError::Truncated { .. })));
    }
    let mut header = header(12, 6);
    header[..4].copy_from_slice(&7u32.to_le_bytes());
    assert!(matches!(
        wl_wire::parse_frame(&header),
        Err(WireError::Truncated { needed: 12, available: 8 })
    ));
    header.extend_from_slice(&[0, 0, 0, 0]);
    assert!(wl_wire::parse_frame(&header).is_ok());
}

#[test]
fn impossible_sizes_are_rejected() {
    for size in [0u16, 4, 6, 10, 65_534] {
        let frame = header(size, 0);
        assert!(matches!(wl_wire::frame_size(&frame), Err(WireError::InvalidSize { .. })));
    }
    let frame = header(65_532, 0);
    assert_eq_size(&frame, 65_532);
}

fn assert_eq_size(frame: &[u8], expected: usize) {
    assert_eq!(wl_wire::frame_size(frame).unwrap(), Some(expected));
}

fn header(size: u16, opcode: u16) -> Vec<u8> {
    let mut frame = Vec::new();
    frame.extend_from_slice(&7u32.to_le_bytes());
    let word = (u32::from(size) << 16) | u32::from(opcode);
    frame.extend_from_slice(&word.to_le_bytes());
    frame
}

#[test]
fn malformed_strings_are_rejected() {
    let zero_len = raw_frame(9, 2, &[0, 0, 0, 0]);
    assert!(matches!(
        wl_wire::decode_request(&zero_len, Interface::XdgToplevel, 2),
        Err(WireError::InvalidString { .. })
    ));

    let no_nul = raw_frame(9, 2, &[4, 0, 0, 0, b'a', b'b', b'c', b'd']);
    assert!(matches!(
        wl_wire::decode_request(&no_nul, Interface::XdgToplevel, 2),
        Err(WireError::InvalidString { .. })
    ));

    let bad_utf8 = raw_frame(9, 2, &[2, 0, 0, 0, 0xff, 0, 0, 0]);
    assert!(matches!(
        wl_wire::decode_request(&bad_utf8, Interface::XdgToplevel, 2),
        Err(WireError::InvalidUtf8)
    ));

    let trailing = raw_frame(9, 2, &[2, 0, 0, 0, b'a', 0, 0, 0, 0xaa, 0xbb, 0xcc, 0xdd]);
    assert!(matches!(
        wl_wire::decode_request(&trailing, Interface::XdgToplevel, 2),
        Err(WireError::TrailingBytes(4))
    ));
}

fn raw_frame(object: u32, opcode: u16, payload: &[u8]) -> Vec<u8> {
    let mut body = payload.to_vec();
    while !body.len().is_multiple_of(4) {
        body.push(0);
    }
    let mut frame = header(u16::try_from(8 + body.len()).unwrap(), opcode);
    frame[..4].copy_from_slice(&object.to_le_bytes());
    frame.extend_from_slice(&body);
    frame
}

#[test]
fn encoding_oversize_messages_is_refused() {
    let message = Message { object_id: 9, opcode: 2, args: vec![Arg::Array(vec![0u8; 65_600])] };
    assert!(matches!(message.encode(), Err(WireError::MessageTooLarge { .. })));
    assert!(
        wl_wire::encode_request(
            6,
            Interface::WlShm,
            0,
            &[Arg::NewId(10), Arg::Fd(0), Arg::Int(0x4000_0000)],
        )
        .is_ok()
    );
    assert_eq!(shm_format::ARGB8888, 0);
    assert_eq!(shm_format::XRGB8888, 1);
}

#[test]
fn fuzzed_frames_never_panic() {
    let signatures: &[&[ArgType]] = &[
        &[],
        &[ArgType::Uint],
        &[ArgType::String],
        &[ArgType::Array],
        &[ArgType::Uint, ArgType::String, ArgType::Uint],
        &[ArgType::Int, ArgType::Int, ArgType::Array],
    ];
    for len in 0..=256usize {
        for seed in 0..32u8 {
            let bytes: Vec<u8> = (0..len)
                .map(|index| (index as u8).wrapping_mul(31).wrapping_add(seed.wrapping_mul(17)))
                .collect();
            let _ = wl_wire::frame_size(&bytes);
            if let Ok((raw, _)) = wl_wire::parse_frame(&bytes) {
                for signature in signatures {
                    let _ = wl_wire::decode_args(raw.payload, signature);
                }
            }
            let mut with_header = header(8, 0);
            with_header.extend_from_slice(&bytes);
            let _ = wl_wire::parse_frame(&with_header);
        }
    }
}
