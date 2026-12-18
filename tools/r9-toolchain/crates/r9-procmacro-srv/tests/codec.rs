#![forbid(unsafe_code)]

use std::io::{self, Read, Write};

use r9_procmacro_srv::codec::{MAX_FRAME_LEN, read_frame, write_frame};
use r9_procmacro_srv::error::{ErrorCode, RpcError};
use r9_procmacro_srv::protocol::{
    MacroInfo, MacroKind, Request, Response, decode_request, decode_response, encode_request,
    encode_response,
};

fn all_requests() -> Vec<Request> {
    vec![
        Request::VersionCheck { protocol: 1 },
        Request::ListMacros,
        Request::ExpandDerive {
            macro_name: String::from("DemoDebug"),
            item: String::from("struct Point { x: i32, y: i32 }"),
        },
        Request::ExpandAttr {
            macro_name: String::from("demo_attr"),
            attribute: String::from("tag = \"v1\""),
            item: String::from("fn f() {}"),
        },
        Request::ExpandFnLike {
            macro_name: String::from("demo_upper"),
            input: String::from("sh-pipe"),
        },
        Request::Shutdown,
    ]
}

fn all_responses() -> Vec<Response> {
    vec![
        Response::Version {
            protocol: 1,
            implementation: String::from("r9-procmacro-srv/demo-macro"),
        },
        Response::MacroList {
            macros: vec![
                MacroInfo { name: String::from("DemoDebug"), kind: MacroKind::Derive },
                MacroInfo { name: String::from("demo_attr"), kind: MacroKind::Attribute },
                MacroInfo { name: String::from("demo_upper"), kind: MacroKind::FunctionLike },
            ],
        },
        Response::Expanded { code: String::from("expanded") },
        Response::Error {
            code: ErrorCode::UnknownMacro,
            message: String::from("unknown macro: Nope"),
        },
        Response::Error {
            code: ErrorCode::UnsupportedProtocol,
            message: String::from("unsupported protocol"),
        },
        Response::Error { code: ErrorCode::InvalidInput, message: String::from("invalid input") },
        Response::Error {
            code: ErrorCode::ExpansionFailed,
            message: String::from("expansion failed"),
        },
        Response::Error {
            code: ErrorCode::UnsupportedOperation,
            message: String::from("unsupported operation"),
        },
        Response::Error { code: ErrorCode::Internal, message: String::from("internal") },
        Response::ShutdownAck,
    ]
}

#[test]
fn requests_roundtrip() {
    for request in all_requests() {
        let bytes = encode_request(&request).expect("encode request");
        let decoded = decode_request(&bytes).expect("decode request");
        assert_eq!(decoded, request);
    }
}

#[test]
fn responses_roundtrip() {
    for response in all_responses() {
        let bytes = encode_response(&response).expect("encode response");
        let decoded = decode_response(&bytes).expect("decode response");
        assert_eq!(decoded, response);
    }
}

#[test]
fn frame_roundtrip() {
    let payload = b"a framed payload";
    let mut wire = Vec::new();
    write_frame(&mut wire, payload).expect("write frame");
    assert_eq!(wire.len(), 4 + payload.len());
    assert_eq!(&wire[..4], &(payload.len() as u32).to_be_bytes());

    let mut input = wire.as_slice();
    let read = read_frame(&mut input).expect("read frame");
    assert_eq!(read, payload);
    assert!(input.is_empty());
}

#[test]
fn empty_frame_roundtrips() {
    let mut wire = Vec::new();
    write_frame(&mut wire, &[]).expect("write frame");
    assert_eq!(wire, vec![0, 0, 0, 0]);
    let mut input = wire.as_slice();
    assert_eq!(read_frame(&mut input).expect("read frame"), Vec::<u8>::new());
}

#[test]
fn clean_eof_at_frame_boundary() {
    let mut empty: &[u8] = &[];
    assert!(matches!(read_frame(&mut empty), Err(RpcError::Eof)));
}

#[test]
fn truncated_header_is_an_error() {
    let mut input: &[u8] = &[0, 0];
    match read_frame(&mut input) {
        Err(RpcError::TruncatedFrame { expected: 4, actual: 2 }) => {}
        other => panic!("expected truncated header error, got {other:?}"),
    }
}

#[test]
fn truncated_body_is_an_error() {
    let mut wire = (10u32).to_be_bytes().to_vec();
    wire.extend_from_slice(b"abc");
    let mut input = wire.as_slice();
    match read_frame(&mut input) {
        Err(RpcError::TruncatedFrame { expected: 10, actual: 3 }) => {}
        other => panic!("expected truncated body error, got {other:?}"),
    }
}

#[test]
fn oversized_frame_header_is_rejected_before_body_read() {
    let too_big = MAX_FRAME_LEN + 1;
    let header = (too_big as u32).to_be_bytes();
    let mut input = header.as_slice();
    match read_frame(&mut input) {
        Err(RpcError::FrameTooLarge { len, max }) => {
            assert_eq!(len, too_big);
            assert_eq!(max, MAX_FRAME_LEN);
        }
        other => panic!("expected frame too large, got {other:?}"),
    }
}

#[test]
fn oversized_frame_writes_are_rejected() {
    let oversized = vec![0u8; MAX_FRAME_LEN + 1];
    let mut sink = Vec::new();
    assert!(matches!(
        write_frame(&mut sink, &oversized),
        Err(RpcError::FrameTooLarge { len, max }) if len == oversized.len() && max == MAX_FRAME_LEN
    ));
    assert!(sink.is_empty());
}

#[test]
fn oversized_encoded_message_is_rejected_before_writing() {
    let huge = "x".repeat(MAX_FRAME_LEN);
    let request = Request::ExpandFnLike { macro_name: String::from("demo_upper"), input: huge };
    assert!(matches!(encode_request(&request), Err(RpcError::FrameTooLarge { .. })));
}

#[test]
fn unknown_request_tag_is_a_protocol_error() {
    match decode_request(&[0xFF]) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("request tag")),
        other => panic!("expected protocol error, got {other:?}"),
    }
}

#[test]
fn unknown_response_tag_is_a_protocol_error() {
    match decode_response(&[0xFF]) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("response tag")),
        other => panic!("expected protocol error, got {other:?}"),
    }
}

#[test]
fn trailing_bytes_are_rejected() {
    let mut bytes = encode_request(&Request::ListMacros).expect("encode request");
    bytes.push(0);
    match decode_request(&bytes) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("trailing")),
        other => panic!("expected trailing-byte error, got {other:?}"),
    }

    let mut bytes = encode_response(&Response::ShutdownAck).expect("encode response");
    bytes.push(0);
    match decode_response(&bytes) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("trailing")),
        other => panic!("expected trailing-byte error, got {other:?}"),
    }
}

#[test]
fn invalid_utf8_string_is_rejected() {
    let mut payload = Vec::new();
    payload.push(3); // ExpandDerive
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.push(0xFF);
    payload.extend_from_slice(&0u32.to_be_bytes());
    match decode_request(&payload) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("utf-8")),
        other => panic!("expected utf-8 error, got {other:?}"),
    }
}

#[test]
fn truncated_string_length_is_rejected() {
    let mut payload = Vec::new();
    payload.push(3); // ExpandDerive
    payload.extend_from_slice(&10u32.to_be_bytes());
    payload.extend_from_slice(b"short");
    match decode_request(&payload) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("truncated")),
        other => panic!("expected truncated payload error, got {other:?}"),
    }
}

#[test]
fn huge_string_length_is_rejected_without_panicking() {
    let mut payload = Vec::new();
    payload.push(3); // ExpandDerive
    payload.extend_from_slice(&u32::MAX.to_be_bytes());
    payload.extend_from_slice(b"tiny");
    match decode_request(&payload) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("truncated")),
        other => panic!("expected truncated payload error, got {other:?}"),
    }
}

#[test]
fn unknown_error_code_is_rejected() {
    let mut payload = Vec::new();
    payload.push(4); // Response::Error
    payload.push(0xFF);
    payload.extend_from_slice(&0u32.to_be_bytes());
    match decode_response(&payload) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("error code")),
        other => panic!("expected unknown error code error, got {other:?}"),
    }
}

#[test]
fn unknown_macro_kind_is_rejected() {
    let mut payload = Vec::new();
    payload.push(2); // Response::MacroList
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.extend_from_slice(&1u32.to_be_bytes());
    payload.push(b'm');
    payload.push(0xFF);
    match decode_response(&payload) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("macro kind")),
        other => panic!("expected unknown macro kind error, got {other:?}"),
    }
}

#[test]
fn huge_macro_count_is_rejected_without_allocating() {
    let mut payload = Vec::new();
    payload.push(2); // Response::MacroList
    payload.extend_from_slice(&u32::MAX.to_be_bytes());
    match decode_response(&payload) {
        Err(RpcError::Protocol(message)) => assert!(message.contains("macro count")),
        other => panic!("expected macro count error, got {other:?}"),
    }
}

#[test]
fn io_read_error_is_propagated() {
    struct FailingReader;
    impl Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "no read"))
        }
    }

    match read_frame(&mut FailingReader) {
        Err(RpcError::Io(err)) => assert_eq!(err.kind(), io::ErrorKind::PermissionDenied),
        other => panic!("expected io error, got {other:?}"),
    }
}

#[test]
fn io_write_error_is_propagated() {
    struct FailingWriter;
    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
            Err(io::Error::new(io::ErrorKind::BrokenPipe, "no write"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    match write_frame(&mut FailingWriter, b"data") {
        Err(RpcError::Io(err)) => assert_eq!(err.kind(), io::ErrorKind::BrokenPipe),
        other => panic!("expected io error, got {other:?}"),
    }
}

#[test]
fn interrupted_reads_are_retried() {
    struct InterruptOnce {
        wire: Vec<u8>,
        pos: usize,
        interrupted: bool,
    }
    impl Read for InterruptOnce {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if !self.interrupted {
                self.interrupted = true;
                return Err(io::Error::new(io::ErrorKind::Interrupted, "try again"));
            }
            let n = (self.wire.len() - self.pos).min(buf.len());
            buf[..n].copy_from_slice(&self.wire[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
    }

    let mut wire = Vec::new();
    write_frame(&mut wire, b"retry me").expect("write frame");
    let mut reader = InterruptOnce { wire, pos: 0, interrupted: false };
    assert_eq!(read_frame(&mut reader).expect("read frame"), b"retry me");
}

#[test]
fn frame_writer_flushes_once() {
    struct CountFlush {
        bytes: Vec<u8>,
        flushes: usize,
    }
    impl Write for CountFlush {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Ok(())
        }
    }

    let mut writer = CountFlush { bytes: Vec::new(), flushes: 0 };
    write_frame(&mut writer, b"flushed").expect("write frame");
    assert_eq!(writer.flushes, 1);
    assert_eq!(writer.bytes.len(), 4 + b"flushed".len());
}
