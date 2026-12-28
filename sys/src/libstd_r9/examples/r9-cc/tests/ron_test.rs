//! Golden and fail-closed tests for the pinned RON/gob codec.

use std::collections::BTreeMap;

use r9_cc::ron::{
    Client, Command, ConnTest, File, Filter, MESSAGE_CLIENT, MESSAGE_COMMAND, MESSAGE_FILE,
    MESSAGE_HEARTBEAT, Message, Process, Response,
};
use r9_cc::ron_gob::{
    GobDecoder, GobEncoder, GobError, TYPE_DEFINITIONS, exchange_ron_magic, read_ron_magic,
    write_ron_magic,
};

const V_HANDSHAKE: &[u8] = include_bytes!("vectors/01-handshake.gob");
const V_COMMAND: &[u8] = include_bytes!("vectors/02-command.gob");
const V_FILE_CHUNK: &[u8] = include_bytes!("vectors/03-file-chunk.gob");
const V_FILE_REQUEST: &[u8] = include_bytes!("vectors/04-file-request.gob");
const V_HEARTBEAT: &[u8] = include_bytes!("vectors/05-heartbeat.gob");
const V_CLIENT_HEARTBEAT: &[u8] = include_bytes!("vectors/06-client-heartbeat.gob");
const V_DEFS: &[u8] = include_bytes!("vectors/type-definitions.bin");

fn decode_one(bytes: &[u8]) -> Message {
    let mut decoder = GobDecoder::new(bytes);
    let msg = decoder.decode_message().expect("decode vector");
    assert_eq!(decoder.type_count(), 13, "all pinned types parsed");
    assert!(matches!(decoder.decode_message(), Err(GobError::Eof)), "vector has one message");
    msg
}

fn encode_one(msg: &Message) -> Vec<u8> {
    let mut encoder = GobEncoder::new(Vec::new());
    encoder.encode_message(msg).expect("encode");
    assert!(encoder.types_sent());
    encoder.into_inner()
}

#[test]
fn handshake_vector_decodes_and_reencodes() {
    let msg = decode_one(V_HANDSHAKE);
    assert_eq!(msg.msg_type, MESSAGE_CLIENT);
    assert_eq!(msg.uuid, "11111111-2222-3333-4444-555555555555");
    assert_eq!(msg.error, "");
    assert!(msg.commands.is_empty());
    assert_eq!(msg.version, "v1");
    assert!(msg.file.is_none());

    let client = msg.client.as_ref().expect("client");
    assert_eq!(client.uuid, "11111111-2222-3333-4444-555555555555");
    assert_eq!(client.arch, "aarch64");
    assert_eq!(client.os, "plan9");
    assert_eq!(client.version, "r9-cc-0.1.0");
    assert_eq!(client.hostname, "cpu01");
    assert_eq!(client.ips, vec!["10.0.0.1", "fe80::1"]);
    assert_eq!(client.macs, vec!["02:00:00:00:00:01"]);
    assert_eq!(client.capabilities, vec!["exec", "files"]);
    assert_eq!(client.sha256, "abc0123");
    assert_eq!(client.last_command_id, 0);
    assert!(client.responses.is_empty());
    assert_eq!(client.tags.get("role").map(String::as_str), Some("cpu"));
    let process = client.processes.get(&42).expect("process 42");
    assert_eq!(process.pid, 42);
    assert_eq!(process.command, vec!["/bin/rc", "-c", "sleep 100"]);

    let encoded = encode_one(&msg);
    assert_eq!(encoded, V_HANDSHAKE);
}

#[test]
fn command_vector_decodes_all_nested_fields() {
    let msg = decode_one(V_COMMAND);
    assert_eq!(msg.msg_type, MESSAGE_COMMAND);
    assert_eq!(msg.uuid, "11111111-2222-3333-4444-555555555555");
    assert_eq!(msg.version, "v1");
    assert!(msg.client.is_none());
    assert!(msg.file.is_none());
    assert_eq!(msg.commands.len(), 2);

    let cmd7 = msg.commands.get(&7).expect("command 7");
    assert_eq!(cmd7.id, 7);
    assert_eq!(cmd7.serial, 9001);
    assert!(!cmd7.background);
    assert_eq!(cmd7.command, vec!["/bin/rc", "-c", "echo hello"]);
    assert_eq!(cmd7.files_send, vec!["script.rc"]);
    assert_eq!(cmd7.files_recv, vec!["/tmp/out.txt"]);
    let test = cmd7.conn_test.as_ref().expect("conn test");
    assert_eq!(test.endpoint, "tcp!10.0.0.2:564");
    assert_eq!(test.wait, 5_000_000_000);
    assert_eq!(test.packet, vec![1, 2, 3]);
    assert_eq!(cmd7.pid, 0);
    assert_eq!(cmd7.kill_all, "");
    assert_eq!(cmd7.level, Some(2));
    let filter = cmd7.filter.as_ref().expect("filter");
    assert_eq!(filter.uuid, "");
    assert_eq!(filter.hostname, "cpu01");
    assert_eq!(filter.arch, "");
    assert_eq!(filter.os, "");
    assert_eq!(filter.mac, "");
    assert_eq!(filter.ip, "10.0.0.1");
    assert_eq!(filter.tags.get("role").map(String::as_str), Some("cpu"));
    assert_eq!(cmd7.checked_in, vec!["uuid-a"]);
    assert_eq!(cmd7.issued, 2);
    assert_eq!(cmd7.prefix, "p1");
    assert!(cmd7.once);
    assert_eq!(cmd7.stdin, "inpipe");
    assert_eq!(cmd7.stdout, "outpipe");
    assert_eq!(cmd7.stderr, "errpipe");
    assert_eq!(cmd7.session, "user");
    assert_eq!(cmd7.timeout, 30_000_000_000);

    let cmd8 = msg.commands.get(&8).expect("command 8");
    assert_eq!(cmd8.id, 8);
    assert_eq!(cmd8.serial, 9002);
    assert!(cmd8.background);
    assert_eq!(cmd8.command, vec!["sleep", "10"]);
    assert_eq!(cmd8.pid, -1);
    assert_eq!(cmd8.kill_all, "sleep");
    assert!(cmd8.files_send.is_empty());
    assert!(cmd8.files_recv.is_empty());
    assert!(cmd8.conn_test.is_none());
    assert!(cmd8.level.is_none());
    assert!(cmd8.filter.is_none());
    assert!(!cmd8.once);
    assert_eq!(cmd8.timeout, 0);

    // Go's map iteration order put key 8 before key 7 in the vector; our
    // encoder is deterministic sorted, so verify via decode round-trip.
    let encoded = encode_one(&msg);
    assert!(encoded.starts_with(V_DEFS));
    let round = decode_one(&encoded);
    assert_eq!(round, msg);
}

#[test]
fn file_chunk_and_request_vectors_decode_and_reencode() {
    let chunk = decode_one(V_FILE_CHUNK);
    assert_eq!(chunk.msg_type, MESSAGE_FILE);
    assert_eq!(chunk.uuid, "11111111-2222-3333-4444-555555555555");
    let file = chunk.file.as_ref().expect("file");
    assert_eq!(file.id, 7);
    assert_eq!(file.name, "payload.bin");
    assert_eq!(file.perm, 0o755);
    assert!(!file.update);
    assert_eq!(file.data, Some(vec![0, 1, 2, 3, 0xfe, 0xff]));
    assert_eq!(file.offset, 0);
    assert!(!file.eof);
    assert_eq!(file.size, 123456);
    assert_eq!(file.hash, "deadbeef");
    assert!(!file.unchanged);
    assert_eq!(encode_one(&chunk), V_FILE_CHUNK);

    let request = decode_one(V_FILE_REQUEST);
    assert_eq!(request.msg_type, MESSAGE_FILE);
    let file = request.file.as_ref().expect("file request");
    assert_eq!(file.id, 0);
    assert_eq!(file.name, "script.rc");
    assert_eq!(file.perm, 0);
    assert_eq!(file.data, None);
    assert_eq!(file.offset, 0);
    assert!(!file.eof);
    assert_eq!(file.size, 100);
    assert_eq!(file.hash, "abc");
    assert!(!file.unchanged);
    assert_eq!(encode_one(&request), V_FILE_REQUEST);
}

#[test]
fn heartbeat_vectors_decode_and_reencode() {
    let heartbeat = decode_one(V_HEARTBEAT);
    assert_eq!(heartbeat.msg_type, MESSAGE_HEARTBEAT);
    assert_eq!(heartbeat.version, "v1");
    assert!(heartbeat.client.is_none());
    assert!(heartbeat.commands.is_empty());
    assert_eq!(encode_one(&heartbeat), V_HEARTBEAT);

    let state = decode_one(V_CLIENT_HEARTBEAT);
    assert_eq!(state.msg_type, MESSAGE_CLIENT);
    assert_eq!(state.uuid, "11111111-2222-3333-4444-555555555555");
    assert_eq!(state.version, "v1");
    let client = state.client.as_ref().expect("client");
    assert_eq!(client.uuid, "11111111-2222-3333-4444-555555555555");
    assert_eq!(client.arch, "aarch64");
    assert_eq!(client.os, "plan9");
    assert_eq!(client.version, "r9-cc-0.1.0");
    assert_eq!(client.hostname, "cpu01");
    assert!(client.ips.is_empty());
    assert!(client.macs.is_empty());
    assert!(client.capabilities.is_empty());
    assert_eq!(client.sha256, "");
    assert!(client.processes.is_empty());
    assert!(client.tags.is_empty());
    assert_eq!(client.last_command_id, 7);
    assert_eq!(client.responses.len(), 2);
    assert_eq!(client.responses[0].id, 7);
    assert_eq!(client.responses[0].stdout, b"hello\n");
    assert_eq!(client.responses[0].stderr, b"warn\n");
    assert_eq!(client.responses[0].exit_code, 3);
    assert!(client.responses[0].record_exit_code);
    assert_eq!(client.responses[1].id, 8);
    assert!(client.responses[1].stdout.is_empty());
    assert!(client.responses[1].stderr.is_empty());
    assert_eq!(client.responses[1].exit_code, 0);
    assert!(!client.responses[1].record_exit_code);
    assert_eq!(encode_one(&state), V_CLIENT_HEARTBEAT);
}

#[test]
fn rust_built_messages_roundtrip_and_stream_reuses_types() {
    let mut commands = BTreeMap::new();
    commands.insert(
        2,
        Command {
            id: 2,
            serial: 77,
            background: true,
            command: vec!["prog".into(), "arg".into()],
            files_send: vec!["a.bin".into()],
            files_recv: vec!["/tmp/out".into()],
            conn_test: Some(ConnTest {
                endpoint: "tcp://127.0.0.1:9".into(),
                wait: 250_000_000,
                packet: vec![9, 8, 7],
            }),
            pid: 12,
            kill_all: "prog".into(),
            level: Some(3),
            filter: Some(Filter {
                uuid: "u".into(),
                hostname: "h".into(),
                arch: "aarch64".into(),
                os: "plan9".into(),
                mac: "m".into(),
                ip: "10.0.0.9".into(),
                tags: BTreeMap::from([("k".into(), "v".into())]),
            }),
            checked_in: vec!["u".into()],
            issued: 4,
            prefix: "p".into(),
            once: true,
            stdin: "in".into(),
            stdout: "out".into(),
            stderr: "err".into(),
            session: "user".into(),
            timeout: 1_000_000,
        },
    );
    commands.insert(
        10,
        Command {
            id: 10,
            background: false,
            command: vec!["/bin/echo".into(), "hi".into()],
            ..Command::default()
        },
    );
    let first = Message {
        msg_type: MESSAGE_COMMAND,
        uuid: "u-1".into(),
        commands,
        version: "v1".into(),
        ..Message::default()
    };
    let mut responses = Vec::new();
    responses.push(Response {
        id: 2,
        stdout: b"bin\x00\xff".to_vec(),
        stderr: b"err\n".to_vec(),
        exit_code: -1,
        record_exit_code: true,
    });
    let second = Message {
        msg_type: MESSAGE_CLIENT,
        uuid: "u-1".into(),
        client: Some(Client {
            uuid: "u-1".into(),
            arch: "x86_64".into(),
            os: "plan9".into(),
            version: "r9-cc-0.1.0".into(),
            hostname: "node".into(),
            ips: vec!["10.0.0.2".into()],
            macs: vec!["02:00:00:00:00:02".into()],
            capabilities: vec!["exec".into()],
            sha256: String::new(),
            processes: BTreeMap::from([(
                42,
                Process { pid: 42, command: vec!["sleep".into(), "9".into()] },
            )]),
            tags: BTreeMap::from([("r".into(), "1".into())]),
            responses,
            last_command_id: 10,
        }),
        file: Some(File {
            id: 2,
            name: "x.bin".into(),
            perm: 0o640,
            update: true,
            data: Some(Vec::new()),
            offset: 0,
            eof: true,
            size: 0,
            hash: "h".into(),
            unchanged: false,
        }),
        version: "v1".into(),
        ..Message::default()
    };

    let mut encoder = GobEncoder::new(Vec::new());
    encoder.encode_message(&first).unwrap();
    let after_first = encoder.get_ref().len();
    assert!(encoder.get_ref().starts_with(V_DEFS));
    encoder.encode_message(&second).unwrap();
    let stream = encoder.into_inner();
    assert!(stream.len() > after_first);

    let mut decoder = GobDecoder::new(stream.as_slice());
    let got_first = decoder.decode_message().unwrap();
    assert_eq!(got_first, first);
    let got_second = decoder.decode_message().unwrap();
    assert_eq!(got_second, second);
    assert_eq!(decoder.type_count(), 13);
    assert!(matches!(decoder.decode_message(), Err(GobError::Eof)));

    // Empty Data Some(vec![]) stays present; None stays absent.
    let file = got_second.file.expect("file");
    assert_eq!(file.data, Some(Vec::new()));
    let request = File { data: None, ..File::default() };
    let msg = Message { msg_type: MESSAGE_FILE, file: Some(request.clone()), ..Message::default() };
    let bytes = encode_one(&msg);
    let back = decode_one(&bytes);
    assert_eq!(back.file, Some(request));

    // Deterministic encoding: same message twice gives identical bytes.
    assert_eq!(encode_one(&first), encode_one(&first));
}

#[test]
fn ron_magic_is_exact_both_directions() {
    let mut wire = Vec::new();
    write_ron_magic(&mut wire).unwrap();
    assert_eq!(wire, b"RON");
    read_ron_magic(&mut wire.as_slice()).unwrap();

    let mut input = b"RON".as_slice();
    let mut output = Vec::new();
    exchange_ron_magic(&mut input, &mut output).unwrap();
    assert_eq!(output, b"RON");

    assert!(read_ron_magic(&mut b"NO!".as_slice()).is_err());
    assert!(read_ron_magic(&mut b"RO".as_slice()).is_err());
    assert!(read_ron_magic(&mut b"RONX".as_slice()).is_ok());
}

// ---------------------------------------------------------------------------
// Hand-built descriptor helpers for remote-ID / malformed tests
// ---------------------------------------------------------------------------

fn t_uint(x: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if x <= 0x7f {
        out.push(x as u8);
    } else {
        let bits = 64 - x.leading_zeros();
        let width = ((bits + 7) / 8) as u8;
        out.push(0u8.wrapping_sub(width));
        for shift in (0..width).rev() {
            out.push((x >> (shift * 8)) as u8);
        }
    }
    out
}

fn t_int(i: i64) -> Vec<u8> {
    let x = if i < 0 { ((!i as u64) << 1) | 1 } else { (i as u64) << 1 };
    t_uint(x)
}

fn t_str(s: &str) -> Vec<u8> {
    let mut out = t_uint(s.len() as u64);
    out.extend_from_slice(s.as_bytes());
    out
}

fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = t_uint(payload.len() as u64);
    out.extend_from_slice(payload);
    out
}

fn common_type(name: &str, id: i64) -> Vec<u8> {
    let mut out = t_uint(1);
    out.extend_from_slice(&t_str(name));
    out.extend_from_slice(&t_uint(1));
    out.extend_from_slice(&t_int(id));
    out.push(0);
    out
}

fn field_type(name: &str, id: i64) -> Vec<u8> {
    let mut out = t_uint(1);
    out.extend_from_slice(&t_str(name));
    out.extend_from_slice(&t_uint(1));
    out.extend_from_slice(&t_int(id));
    out.push(0);
    out
}

fn struct_descriptor_frame(id: i64, name: &str, fields: &[(&str, i64)]) -> Vec<u8> {
    // wireType{StructT: ...} -> field 2 delta 3
    let mut wire = t_uint(3);
    // structType{CommonType, Field []fieldType}
    wire.extend_from_slice(&t_uint(1));
    wire.extend_from_slice(&common_type(name, id));
    wire.extend_from_slice(&t_uint(1));
    wire.extend_from_slice(&t_uint(fields.len() as u64));
    for (field_name, field_id) in fields {
        wire.extend_from_slice(&field_type(field_name, *field_id));
    }
    wire.push(0); // structType terminator
    wire.push(0); // wireType terminator
    let mut payload = t_int(-id);
    payload.extend_from_slice(&wire);
    frame(&payload)
}

fn custom_message_stream() -> Vec<u8> {
    // Message id 200 with a future unknown field and only Type/Version used.
    let mut stream =
        struct_descriptor_frame(200, "Message", &[("Type", 2), ("Future", 6), ("Version", 6)]);
    let mut value = t_int(200);
    value.extend_from_slice(&t_uint(1));
    value.extend_from_slice(&t_int(6)); // Type = HEARTBEAT
    value.extend_from_slice(&t_uint(1));
    value.extend_from_slice(&t_str("ignored-future-field"));
    value.extend_from_slice(&t_uint(1));
    value.extend_from_slice(&t_str("v1"));
    value.push(0);
    stream.extend_from_slice(&frame(&value));
    stream
}

#[test]
fn decoder_accepts_remote_type_ids_and_ignores_unknown_fields() {
    let stream = custom_message_stream();
    let mut decoder = GobDecoder::new(stream.as_slice());
    let msg = decoder.decode_message().expect("custom type ids");
    assert_eq!(msg.msg_type, MESSAGE_HEARTBEAT);
    assert_eq!(msg.version, "v1");
    assert_eq!(decoder.type_count(), 1);
}

#[test]
fn malformed_and_unsupported_inputs_fail_closed() {
    // Out-of-order: value before any type descriptor.
    let mut out_of_order = t_int(200);
    out_of_order.push(0);
    assert!(matches!(
        GobDecoder::new(frame(&out_of_order).as_slice()).decode_message(),
        Err(GobError::UnknownType(200))
    ));

    // Type id below Go's first user id.
    let low_id = struct_descriptor_frame(10, "Message", &[("Type", 2)]);
    assert!(matches!(
        GobDecoder::new(low_id.as_slice()).decode_message(),
        Err(GobError::InvalidTypeId(10))
    ));

    // Value type id zero.
    let zero_id = frame(&t_int(0));
    assert!(matches!(
        GobDecoder::new(zero_id.as_slice()).decode_message(),
        Err(GobError::InvalidTypeId(0))
    ));

    // Duplicate type definition.
    let desc = struct_descriptor_frame(200, "Message", &[("Type", 2)]);
    let mut duplicate = desc.clone();
    duplicate.extend_from_slice(&desc);
    assert!(matches!(
        GobDecoder::new(duplicate.as_slice()).decode_message(),
        Err(GobError::DuplicateType(200))
    ));

    // Embedded CommonType.Id mismatch.
    let mut payload = t_int(-200);
    payload.extend_from_slice(&t_uint(3));
    payload.extend_from_slice(&t_uint(1));
    payload.extend_from_slice(&common_type("Message", 201));
    payload.extend_from_slice(&t_uint(1));
    payload.extend_from_slice(&t_uint(1));
    payload.extend_from_slice(&field_type("Type", 2));
    payload.push(0);
    payload.push(0);
    assert!(GobDecoder::new(frame(&payload).as_slice()).decode_message().is_err());

    // Trailing bytes after a type descriptor and after a value.
    let mut payload_desc = t_int(-200);
    payload_desc.extend_from_slice(&t_uint(3));
    payload_desc.extend_from_slice(&t_uint(1));
    payload_desc.extend_from_slice(&common_type("Message", 200));
    payload_desc.extend_from_slice(&t_uint(1));
    payload_desc.extend_from_slice(&t_uint(1));
    payload_desc.extend_from_slice(&field_type("Type", 2));
    payload_desc.push(0);
    payload_desc.push(0);
    payload_desc.push(0); // extra after wireType terminator
    assert!(matches!(
        GobDecoder::new(frame(&payload_desc).as_slice()).decode_message(),
        Err(GobError::TrailingBytes)
    ));

    // Append a byte inside the last frame by rewriting it as a longer frame.
    let mut desc_only = struct_descriptor_frame(200, "Message", &[("Type", 2)]);
    let mut value = t_int(200);
    value.extend_from_slice(&t_uint(1));
    value.extend_from_slice(&t_int(6));
    value.push(0);
    value.push(1); // trailing byte inside value message
    desc_only.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(desc_only.as_slice()).decode_message(),
        Err(GobError::TrailingBytes)
    ));

    // Unknown/unsupported field type reference (unknown ID and float).
    let mut bad_ref = struct_descriptor_frame(200, "Message", &[("Type", 999)]);
    let mut value = t_int(200);
    value.push(0);
    bad_ref.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(bad_ref.as_slice()).decode_message(),
        Err(GobError::UnknownType(999))
    ));
    let mut float_ref = struct_descriptor_frame(200, "Message", &[("Type", 4)]);
    float_ref.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(float_ref.as_slice()).decode_message(),
        Err(GobError::UnsupportedType(_))
    ));

    // Unsupported wireType kinds (array, GobEncoder).
    for field in [0u8, 4, 5, 6] {
        let mut payload = t_int(-200);
        payload.extend_from_slice(&t_uint(field as u64 + 1));
        payload.push(0);
        let err = GobDecoder::new(frame(&payload).as_slice()).decode_message();
        assert!(matches!(err, Err(GobError::UnsupportedType(_))), "field {field}: {err:?}");
    }

    // Wrong top-level type name.
    let wrong = struct_descriptor_frame(200, "NotMessage", &[("Type", 2)]);
    let mut stream = wrong;
    let mut value = t_int(200);
    value.push(0);
    stream.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(stream.as_slice()).decode_message(),
        Err(GobError::UnsupportedType(_))
    ));

    // Missing struct terminator.
    let desc = struct_descriptor_frame(200, "Message", &[("Type", 2)]);
    let mut truncated_value = desc.clone();
    let mut value = t_int(200);
    value.extend_from_slice(&t_uint(1));
    value.extend_from_slice(&t_int(6));
    truncated_value.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(truncated_value.as_slice()).decode_message(),
        Err(GobError::UnexpectedEof)
    ));

    // Invalid UTF-8 in a string field.
    let desc = struct_descriptor_frame(200, "Message", &[("Version", 6)]);
    let mut stream = desc.clone();
    let mut value = t_int(200);
    value.extend_from_slice(&t_uint(1));
    value.extend_from_slice(&t_uint(1));
    value.push(0xff);
    value.push(0);
    stream.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(stream.as_slice()).decode_message(),
        Err(GobError::InvalidUtf8)
    ));

    // Field number out of range in a struct value.
    let desc = struct_descriptor_frame(200, "Message", &[("Type", 2)]);
    let mut stream = desc.clone();
    let mut value = t_int(200);
    value.extend_from_slice(&t_uint(5)); // field 4, descriptor has 1 field
    value.extend_from_slice(&t_int(1));
    value.push(0);
    stream.extend_from_slice(&frame(&value));
    assert!(matches!(
        GobDecoder::new(stream.as_slice()).decode_message(),
        Err(GobError::Malformed(_))
    ));

    // Bad uint widths and oversized frames.
    assert!(matches!(GobDecoder::new(&[0x80u8][..]).decode_message(), Err(GobError::BadUint)));
    assert!(matches!(
        GobDecoder::new(&[0xffu8][..]).decode_message(),
        Err(GobError::UnexpectedEof)
    ));
    let mut huge = vec![0xf8u8];
    huge.extend_from_slice(&[0xff; 8]);
    assert!(matches!(
        GobDecoder::new(huge.as_slice()).decode_message(),
        Err(GobError::MessageTooLarge(_))
    ));
    let short_huge = vec![0xffu8, 0xff, 0, 0, 0];
    assert!(matches!(
        GobDecoder::new(short_huge.as_slice()).decode_message(),
        Err(GobError::UnexpectedEof)
    ));
    let mut bounded = GobDecoder::new(V_HANDSHAKE).with_max_message_size(8);
    assert!(matches!(bounded.decode_message(), Err(GobError::MessageTooLarge(_))));

    // A type sequence with no following value is unexpected EOF.
    assert!(matches!(
        GobDecoder::new(desc.as_slice()).decode_message(),
        Err(GobError::UnexpectedEof)
    ));
}

#[test]
fn truncated_vectors_and_mutations_never_panic() {
    for vector in
        [V_HANDSHAKE, V_COMMAND, V_FILE_CHUNK, V_FILE_REQUEST, V_HEARTBEAT, V_CLIENT_HEARTBEAT]
    {
        for cut in 0..vector.len() {
            let mut decoder = GobDecoder::new(&vector[..cut]);
            assert!(decoder.decode_message().is_err(), "cut {cut} accepted");
        }
        // Deterministic mutations must return Ok or Err, never panic.
        let mut state = 0x1234_5678_9abc_def1u64;
        for _ in 0..64 {
            let mut mutated = vector.to_vec();
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let idx = (state as usize) % mutated.len();
            mutated[idx] ^= (state >> 32) as u8;
            let mut decoder = GobDecoder::new(mutated.as_slice());
            let _ = decoder.decode_message();
        }
    }
    assert!(type_definitions_is_prefix());
}

fn type_definitions_is_prefix() -> bool {
    V_HANDSHAKE.starts_with(TYPE_DEFINITIONS) && V_COMMAND.starts_with(TYPE_DEFINITIONS)
}
