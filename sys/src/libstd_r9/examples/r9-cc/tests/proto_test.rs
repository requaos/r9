//! Host pins for the dual `MMCC` / NDJSON codec.

use std::io::{self, BufReader, Read};

use r9_cc::proto::{
    CcRequest, CcResponse, FLAG_ABS_TESTBED, FLAG_BACKGROUND, HEADER_LEN, MAX_FRAME_BYTES, OP_EXEC,
    OP_FILE_GET, OP_FILE_PUT, OP_KILL, OP_PING, OP_RESP, PROTOCOL_MAGIC, PROTOCOL_VERSION, TLV_CMD,
    TLV_DATA, TLV_PATH, WireFormat, decode_tlv, encode_mmcc_request, encode_ndjson_request,
    encode_ndjson_response, encode_tlv, parse_ndjson_request, read_next_request, tlv_value,
    write_binary_response, write_response,
};

fn requests() -> Vec<CcRequest> {
    vec![
        CcRequest::Ping { id: 1 },
        CcRequest::Exec { id: 2, cmd: String::from("ls /srv"), background: false },
        CcRequest::Exec { id: 3, cmd: String::from("migd --serve &"), background: true },
        CcRequest::FilePut {
            id: 4,
            path: String::from("mig_check.rc"),
            mode: 0o755,
            data: b"#!/bin/rc\nls /srv\n".to_vec(),
            allow_testbed_abs: false,
        },
        CcRequest::FileGet { id: 5, path: String::from("/dev/virtio-ports/ctl") },
        CcRequest::Kill { id: 6, pid: 42 },
    ]
}

#[test]
fn mmcc_requests_roundtrip_through_the_20_byte_header() {
    for request in requests() {
        let frame = encode_mmcc_request(&request).expect("encode");
        assert!(frame.len() >= HEADER_LEN);
        assert_eq!(&frame[0..4], &PROTOCOL_MAGIC);
        assert_eq!(frame[4], PROTOCOL_VERSION);
        assert_eq!(u64::from_le_bytes(frame[8..16].try_into().unwrap()), request.id());
        let declared = u32::from_le_bytes(frame[16..20].try_into().unwrap()) as usize;
        assert_eq!(declared, frame.len() - HEADER_LEN);

        let mut reader = BufReader::new(&frame[..]);
        let (format, decoded) = read_next_request(&mut reader).expect("decode");
        assert_eq!(format, WireFormat::BinaryMmcc);
        assert_eq!(decoded, request);
    }

    assert!(encode_mmcc_request(&CcRequest::Status { id: 7 }).is_err());
}

#[test]
fn mmcc_header_encodes_flags_and_opcodes() {
    let exec = encode_mmcc_request(&CcRequest::Exec {
        id: 9,
        cmd: String::from("beacon -r cpu:mig &"),
        background: true,
    })
    .expect("exec");
    assert_eq!(exec[5], OP_EXEC);
    assert_eq!(u16::from_le_bytes([exec[6], exec[7]]), FLAG_BACKGROUND);

    let put = encode_mmcc_request(&CcRequest::FilePut {
        id: 10,
        path: String::from("/tmp/x"),
        mode: 0o644,
        data: b"x".to_vec(),
        allow_testbed_abs: true,
    })
    .expect("put");
    assert_eq!(put[5], OP_FILE_PUT);
    assert_eq!(u16::from_le_bytes([put[6], put[7]]), FLAG_ABS_TESTBED);
    assert_eq!(u16::from_le_bytes([put[20], put[21]]), 6);
    assert_eq!(u32::from_le_bytes(put[22..26].try_into().unwrap()), 0o644);

    assert_eq!(encode_mmcc_request(&CcRequest::Ping { id: 1 }).unwrap()[5], OP_PING);
    assert_eq!(
        encode_mmcc_request(&CcRequest::FileGet { id: 1, path: String::new() }).unwrap()[5],
        OP_FILE_GET
    );
    assert_eq!(encode_mmcc_request(&CcRequest::Kill { id: 1, pid: 5 }).unwrap()[5], OP_KILL);
}

#[test]
fn mmcc_response_layout_matches_the_bridge() {
    let response = CcResponse {
        id: 9,
        exit_code: 7,
        stdout: b"out".to_vec(),
        stderr: b"err".to_vec(),
        pid: None,
    };
    let mut wire = Vec::new();
    write_binary_response(&mut wire, &response).expect("response");
    assert_eq!(&wire[0..4], &PROTOCOL_MAGIC);
    assert_eq!(wire[5], OP_RESP);
    assert_eq!(u64::from_le_bytes(wire[8..16].try_into().unwrap()), 9);
    assert_eq!(u32::from_le_bytes(wire[16..20].try_into().unwrap()), 18);
    let payload = &wire[20..];
    assert_eq!(i32::from_le_bytes(payload[0..4].try_into().unwrap()), 7);
    assert_eq!(u32::from_le_bytes(payload[4..8].try_into().unwrap()), 3);
    assert_eq!(u32::from_le_bytes(payload[8..12].try_into().unwrap()), 3);
    assert_eq!(&payload[12..15], b"out");
    assert_eq!(&payload[15..18], b"err");
}

#[test]
fn ndjson_requests_roundtrip_and_accept_every_op() {
    for request in requests() {
        let line = encode_ndjson_request(&request);
        assert!(!line.contains('\n'));
        let decoded = parse_ndjson_request(&line).expect("parse");
        assert_eq!(decoded, request);
    }
    assert_eq!(
        parse_ndjson_request(r#"{"id":11,"op":"status"}"#).unwrap(),
        CcRequest::Status { id: 11 }
    );
    assert_eq!(
        parse_ndjson_request(r#"{"id":12,"op":"exec_bg","cmd":"migd &"}"#).unwrap(),
        CcRequest::Exec { id: 12, cmd: String::from("migd &"), background: true }
    );
    assert_eq!(
        parse_ndjson_request(r#"{"id":13,"op":"put_file","path":"a.rc","data":"x","mode":493}"#)
            .unwrap(),
        CcRequest::FilePut {
            id: 13,
            path: String::from("a.rc"),
            mode: 0o755,
            data: b"x".to_vec(),
            allow_testbed_abs: false,
        }
    );
    assert_eq!(
        parse_ndjson_request(r#"{"id":14,"op":"get_file","path":"/dev/null"}"#).unwrap(),
        CcRequest::FileGet { id: 14, path: String::from("/dev/null") }
    );
    assert_eq!(
        parse_ndjson_request(r#"{"id":15,"op":"ping"}"#).unwrap(),
        CcRequest::Ping { id: 15 }
    );
}

#[test]
fn ndjson_string_escapes_roundtrip() {
    let line = r#"{"id":1,"op":"exec","cmd":"echo \"a\\b\"\nprintf \u00e9 \ud83d\ude00"}"#;
    let CcRequest::Exec { cmd, .. } = parse_ndjson_request(line).expect("escapes") else {
        panic!("not an exec");
    };
    assert_eq!(cmd, "echo \"a\\b\"\nprintf é 😀");
    let encoded =
        encode_ndjson_request(&CcRequest::Exec { id: 1, cmd: cmd.clone(), background: false });
    assert_eq!(
        parse_ndjson_request(&encoded).expect("roundtrip"),
        CcRequest::Exec { id: 1, cmd, background: false }
    );
}

#[test]
fn ndjson_response_is_a_single_escaped_line() {
    let response = CcResponse {
        id: 3,
        exit_code: 0,
        stdout: b"a\"b\nc\t".to_vec(),
        stderr: b"e".to_vec(),
        pid: None,
    };
    assert_eq!(
        encode_ndjson_response(&response),
        "{\"id\":3,\"code\":0,\"stdout\":\"a\\\"b\\nc\\t\",\"stderr\":\"e\"}\n"
    );
    let with_pid = CcResponse {
        id: 4,
        exit_code: 0,
        stdout: b"99\n".to_vec(),
        stderr: Vec::new(),
        pid: Some(99),
    };
    assert_eq!(
        encode_ndjson_response(&with_pid),
        "{\"id\":4,\"code\":0,\"stdout\":\"99\\n\",\"stderr\":\"\",\"pid\":99}\n"
    );
}

#[test]
fn dual_framing_interleaves_on_one_stream() {
    let mut stream = Vec::new();
    stream.extend_from_slice(encode_ndjson_request(&CcRequest::Ping { id: 1 }).as_bytes());
    stream.push(b'\n');
    stream.extend_from_slice(
        &encode_mmcc_request(&CcRequest::Exec {
            id: 2,
            cmd: String::from("cat /dev/virtio-ports/ctl"),
            background: false,
        })
        .unwrap(),
    );
    stream.extend_from_slice(b"\r\n  ");
    stream.extend_from_slice(encode_ndjson_request(&CcRequest::Status { id: 3 }).as_bytes());
    stream.push(b'\n');
    stream.extend_from_slice(
        &encode_mmcc_request(&CcRequest::FileGet { id: 4, path: String::from("/dev/null") })
            .unwrap(),
    );

    let mut reader = BufReader::new(&stream[..]);
    let (first, r1) = read_next_request(&mut reader).expect("first");
    assert_eq!(first, WireFormat::Ndjson);
    assert_eq!(r1, CcRequest::Ping { id: 1 });
    let (second, r2) = read_next_request(&mut reader).expect("second");
    assert_eq!(second, WireFormat::BinaryMmcc);
    assert_eq!(r2.id(), 2);
    let (third, r3) = read_next_request(&mut reader).expect("third");
    assert_eq!(third, WireFormat::Ndjson);
    assert_eq!(r3, CcRequest::Status { id: 3 });
    let (fourth, r4) = read_next_request(&mut reader).expect("fourth");
    assert_eq!(fourth, WireFormat::BinaryMmcc);
    assert_eq!(r4.id(), 4);
    assert!(read_next_request(&mut reader).is_err());
}

/// A reader that hands out at most three bytes at a time: the binary header,
/// the payload and the NDJSON line all have to reassemble across reads.
struct ChunkedReader {
    data: Vec<u8>,
    pos: usize,
}

impl Read for ChunkedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.data.len() || buf.is_empty() {
            return Ok(0);
        }
        let n = (self.data.len() - self.pos).min(buf.len()).min(3);
        buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[test]
fn partial_reads_reassemble_frames() {
    let mut stream = Vec::new();
    stream.extend_from_slice(
        &encode_mmcc_request(&CcRequest::Exec {
            id: 1,
            cmd: String::from("a-command-long-enough-to-need-many-chunks"),
            background: true,
        })
        .unwrap(),
    );
    stream.extend_from_slice(b"\n");
    stream.extend_from_slice(encode_ndjson_request(&CcRequest::Ping { id: 2 }).as_bytes());
    stream.push(b'\n');

    let mut reader = BufReader::new(ChunkedReader { data: stream, pos: 0 });
    let (_, first) = read_next_request(&mut reader).expect("binary");
    assert_eq!(first.id(), 1);
    let (_, second) = read_next_request(&mut reader).expect("ndjson");
    assert_eq!(second.id(), 2);
}

#[test]
fn malformed_frames_error_without_panicking() {
    let mut empty = BufReader::new(&b""[..]);
    assert_eq!(read_next_request(&mut empty).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);

    let mut short = BufReader::new(&b"MMCC\x01"[..]);
    assert!(read_next_request(&mut short).is_err());

    let mut bad_magic = Vec::from(*b"MCMM");
    bad_magic.extend_from_slice(&[1, OP_PING, 0, 0]);
    bad_magic.extend_from_slice(&1u64.to_le_bytes());
    bad_magic.extend_from_slice(&0u32.to_le_bytes());
    assert!(read_next_request(&mut BufReader::new(&bad_magic[..])).is_err());

    let mut bad_version = Vec::from(*b"MMCC");
    bad_version.extend_from_slice(&[2, OP_PING, 0, 0]);
    bad_version.extend_from_slice(&1u64.to_le_bytes());
    bad_version.extend_from_slice(&0u32.to_le_bytes());
    assert!(read_next_request(&mut BufReader::new(&bad_version[..])).is_err());

    let mut oversized = Vec::from(*b"MMCC");
    oversized.extend_from_slice(&[1, OP_PING, 0, 0]);
    oversized.extend_from_slice(&1u64.to_le_bytes());
    oversized.extend_from_slice(&((MAX_FRAME_BYTES as u32) + 1).to_le_bytes());
    assert!(read_next_request(&mut BufReader::new(&oversized[..])).is_err());

    let mut truncated = Vec::from(*b"MMCC");
    truncated.extend_from_slice(&[1, OP_EXEC, 0, 0]);
    truncated.extend_from_slice(&1u64.to_le_bytes());
    truncated.extend_from_slice(&8u32.to_le_bytes());
    truncated.extend_from_slice(b"ab");
    assert!(read_next_request(&mut BufReader::new(&truncated[..])).is_err());

    for payload in [b"".as_slice(), b"\x01".as_slice(), b"\xff\xff\x00".as_slice()] {
        let mut frame = Vec::from(*b"MMCC");
        frame.extend_from_slice(&[1, OP_FILE_PUT, 0, 0]);
        frame.extend_from_slice(&1u64.to_le_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        assert!(read_next_request(&mut BufReader::new(&frame[..])).is_err());
    }

    let mut kill_short = Vec::from(*b"MMCC");
    kill_short.extend_from_slice(&[1, OP_KILL, 0, 0]);
    kill_short.extend_from_slice(&1u64.to_le_bytes());
    kill_short.extend_from_slice(&2u32.to_le_bytes());
    kill_short.extend_from_slice(&[1, 2]);
    assert!(read_next_request(&mut BufReader::new(&kill_short[..])).is_err());

    let mut unknown = Vec::from(*b"MMCC");
    unknown.extend_from_slice(&[1, 0x7f, 0, 0]);
    unknown.extend_from_slice(&1u64.to_le_bytes());
    unknown.extend_from_slice(&0u32.to_le_bytes());
    assert!(read_next_request(&mut BufReader::new(&unknown[..])).is_err());

    for line in [
        "{",
        r#"{"op":"exec"}"#,
        r#"{"op":"exec","cmd":\u12}"#,
        r#"{"op":"exec","cmd":"\uD800"}"#,
        r#"{"op":"exec","cmd":"a" "b"}"#,
        r#"{"op":"nope"}"#,
        r#"{"op":"kill","pid":99999999999}"#,
        r#"{"op":"put","path":"a","mode":99999999999}"#,
        r#"{"op":"exec","cmd":"a"
"#,
    ] {
        assert!(parse_ndjson_request(line).is_err(), "{line}");
    }
}

#[test]
fn tlv_codec_roundtrips_and_refuses_truncation() {
    let payload =
        encode_tlv(&[(TLV_CMD, b"ls /srv"), (TLV_PATH, b"x.rc"), (TLV_DATA, b"")]).expect("tlv");
    let fields = decode_tlv(&payload).expect("decode");
    assert_eq!(fields.len(), 3);
    assert_eq!(tlv_value(&fields, TLV_CMD), Some(b"ls /srv".as_slice()));
    assert_eq!(tlv_value(&fields, TLV_PATH), Some(b"x.rc".as_slice()));
    assert_eq!(tlv_value(&fields, TLV_DATA), Some(b"".as_slice()));
    assert!(decode_tlv(&payload[..5]).is_err());
    let mut bad_len = payload.clone();
    bad_len[2..6].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_tlv(&bad_len).is_err());
}

#[test]
fn write_response_chooses_the_request_framing() {
    let response = CcResponse::ok(1, b"PONG\n".to_vec());
    let mut binary = Vec::new();
    write_response(&mut binary, WireFormat::BinaryMmcc, &response).expect("binary");
    assert_eq!(&binary[0..4], &PROTOCOL_MAGIC);

    let mut ndjson = Vec::new();
    write_response(&mut ndjson, WireFormat::Ndjson, &response).expect("ndjson");
    assert_eq!(ndjson, b"{\"id\":1,\"code\":0,\"stdout\":\"PONG\\n\",\"stderr\":\"\"}\n");
}
