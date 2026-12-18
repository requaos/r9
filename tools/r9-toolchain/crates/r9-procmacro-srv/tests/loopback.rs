#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use r9_procmacro_srv::client::Connection;
use r9_procmacro_srv::demo::{
    ATTR_NAME, DEMO_IMPLEMENTATION, DERIVE_NAME, DemoMacro, FN_LIKE_NAME,
};
use r9_procmacro_srv::error::{ErrorCode, RpcError};
use r9_procmacro_srv::protocol::{MacroInfo, MacroKind, PROTOCOL_VERSION, Request, Response};
use r9_procmacro_srv::server::{ServeOutcome, serve};

struct ChannelState {
    bytes: VecDeque<u8>,
    closed: bool,
}

struct Channel {
    state: Mutex<ChannelState>,
    ready: Condvar,
}

impl Channel {
    fn new() -> Arc<Channel> {
        Arc::new(Channel {
            state: Mutex::new(ChannelState { bytes: VecDeque::new(), closed: false }),
            ready: Condvar::new(),
        })
    }
}

struct MemoryReader {
    channel: Arc<Channel>,
}

struct MemoryWriter {
    channel: Arc<Channel>,
}

impl Read for MemoryReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut state =
            self.channel.state.lock().map_err(|_| io::Error::other("duplex mutex poisoned"))?;
        loop {
            if !state.bytes.is_empty() {
                let mut taken = 0;
                for slot in buf.iter_mut() {
                    match state.bytes.pop_front() {
                        Some(byte) => {
                            *slot = byte;
                            taken += 1;
                        }
                        None => break,
                    }
                }
                return Ok(taken);
            }
            if state.closed {
                return Ok(0);
            }
            state = self
                .channel
                .ready
                .wait(state)
                .map_err(|_| io::Error::other("duplex mutex poisoned"))?;
        }
    }
}

impl Write for MemoryWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut state =
            self.channel.state.lock().map_err(|_| io::Error::other("duplex mutex poisoned"))?;
        if state.closed {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "duplex end closed"));
        }
        state.bytes.extend(buf.iter().copied());
        self.channel.ready.notify_all();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for MemoryWriter {
    fn drop(&mut self) {
        if let Ok(mut state) = self.channel.state.lock() {
            state.closed = true;
            self.channel.ready.notify_all();
        }
    }
}

fn memory_duplex() -> ((MemoryReader, MemoryWriter), (MemoryReader, MemoryWriter)) {
    let client_to_server = Channel::new();
    let server_to_client = Channel::new();
    let client = (
        MemoryReader { channel: server_to_client.clone() },
        MemoryWriter { channel: client_to_server.clone() },
    );
    let server =
        (MemoryReader { channel: client_to_server }, MemoryWriter { channel: server_to_client });
    (client, server)
}

fn expected_macros() -> Vec<MacroInfo> {
    vec![
        MacroInfo { name: String::from(DERIVE_NAME), kind: MacroKind::Derive },
        MacroInfo { name: String::from(ATTR_NAME), kind: MacroKind::Attribute },
        MacroInfo { name: String::from(FN_LIKE_NAME), kind: MacroKind::FunctionLike },
    ]
}

#[test]
fn in_memory_duplex_runs_the_full_protocol() -> Result<(), Box<dyn std::error::Error>> {
    let ((client_reader, client_writer), (server_reader, server_writer)) = memory_duplex();

    let server_thread = thread::spawn(move || {
        let mut server = DemoMacro;
        let mut input = server_reader;
        let mut output = server_writer;
        serve(&mut server, &mut input, &mut output)
    });

    let mut connection = Connection::new(client_reader, client_writer);

    let version = connection.version_check()?;
    assert_eq!(version.protocol, PROTOCOL_VERSION);
    assert_eq!(version.implementation, DEMO_IMPLEMENTATION);

    assert_eq!(connection.list_macros()?, expected_macros());

    let derived = connection.expand_derive(DERIVE_NAME, "struct Point { x: i32, y: i32 }")?;
    assert_eq!(
        derived,
        "struct Point { x: i32, y: i32 }\n\
         impl DemoDebug for Point { fn demo_debug(&self) -> &'static str { \"Point\" } }\n"
    );

    let attributed = connection.expand_attr(ATTR_NAME, "tag = \"v1\"", "fn f() {}")?;
    assert_eq!(attributed, "// demo_attr(tag = \"v1\")\nfn f() {}\n");

    let plain_attr = connection.expand_attr(ATTR_NAME, "", "const X: u8 = 1;")?;
    assert_eq!(plain_attr, "// demo_attr\nconst X: u8 = 1;\n");

    let fn_like = connection.expand_fn_like(FN_LIKE_NAME, "Sh-Pipe 9")?;
    assert_eq!(fn_like, "SH-PIPE 9");

    match connection.expand_derive("Missing", "struct X;") {
        Err(RpcError::Remote { code, message }) => {
            assert_eq!(code, ErrorCode::UnknownMacro);
            assert!(message.contains("Missing"));
        }
        other => panic!("expected remote unknown-macro error, got {other:?}"),
    }

    match connection.expand_attr(ATTR_NAME, "x", "   ") {
        Err(RpcError::Remote { code, message }) => {
            assert_eq!(code, ErrorCode::InvalidInput);
            assert!(message.contains("non-empty"));
        }
        other => panic!("expected remote invalid-input error, got {other:?}"),
    }

    let mismatch = connection.request(&Request::VersionCheck { protocol: 99 })?;
    match mismatch {
        Response::Error { code, message } => {
            assert_eq!(code, ErrorCode::UnsupportedProtocol);
            assert!(message.contains("99"));
        }
        other => panic!("expected unsupported-protocol response, got {other:?}"),
    }

    connection.shutdown()?;
    assert!(matches!(connection.receive(), Err(RpcError::Eof)));
    drop(connection);

    let outcome =
        server_thread.join().map_err(|_| io::Error::other("loopback server thread panicked"))??;
    assert_eq!(outcome, ServeOutcome { requests: 10 });
    Ok(())
}
