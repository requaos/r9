//! `r9-cc` — the out-of-band cluster guest responder.
//!
//! Opens `/dev/virtio-ports/cc` (or `--port`), auto-detects native minimega
//! RON/gob `cc` vs private `MMCC`/NDJSON harnesses, and reopens the port
//! after a host disconnect.  `--protocol native` or `--protocol private`
//! pins the framing; the default `auto` waits a short bounded window for
//! host-sent private bytes and otherwise initiates the RON handshake.

#![forbid(unsafe_code)]

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use r9_cc::native::{NativeAgent, ProcessExecutor};
use r9_cc::{CcDaemon, DEFAULT_CC_PORT, DEFAULT_STAGE_ROOT};

const RECONNECT_DELAY: Duration = Duration::from_millis(250);
const DETECT_WINDOW: Duration = Duration::from_millis(450);
const PORT_READ_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtocolMode {
    Auto,
    Native,
    Private,
}

fn usage() {
    eprintln!(
        "usage: r9-cc [--protocol auto|native|private] [--port <path>] [--stage-root <dir>]

Serves the VirtIO multiport console for native minimega cc (RON + Go-gob)
and standalone private harnesses (binary MMCC and NDJSON).
  --protocol <mode>    auto (default), native, or private
  --port <path>        console port (default {DEFAULT_CC_PORT})
  --stage-root <dir>   staging root (default {DEFAULT_STAGE_ROOT})

Native mode uses R9_CC_UUID (or the serial-bound UUID from minimega) and
HOSTNAME / /dev/sysname for metadata.  Auto mode waits up to 450 ms for
host-sent private bytes ('{{' or 'M'); a silent host starts the guest-
initiated RON handshake immediately after that window."
    );
}

enum StreamEvent {
    Data(Vec<u8>),
    Eof,
    Error(io::Error),
}

/// Byte stream backed by a reader thread so auto mode can probe the port
/// with a bounded timeout before committing to a protocol.
struct PortReader {
    rx: mpsc::Receiver<StreamEvent>,
    pending: Vec<u8>,
    pending_pos: usize,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Drop for PortReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl PortReader {
    fn spawn(mut file: File) -> Self {
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread = thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                if thread_stop.load(Ordering::Relaxed) {
                    break;
                }
                match file.read(&mut buf) {
                    Ok(0) => {
                        if !thread_stop.load(Ordering::Relaxed) {
                            let _ = tx.send(StreamEvent::Eof);
                        }
                        break;
                    }
                    Ok(n) => {
                        if thread_stop.load(Ordering::Relaxed) {
                            break;
                        }
                        if tx.send(StreamEvent::Data(buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(e)
                        if e.kind() == ErrorKind::WouldBlock
                            || matches!(e.raw_os_error(), Some(4) | Some(5))
                            || e.to_string().contains("would block") =>
                    {
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    }
                    Err(e) => {
                        if !thread_stop.load(Ordering::Relaxed) {
                            let _ = tx.send(StreamEvent::Error(e));
                        }
                        break;
                    }
                }
            }
        });
        Self {
            rx,
            pending: Vec::new(),
            pending_pos: 0,
            stop,
            thread: Some(thread),
        }
    }

    fn probe(&mut self, window: Duration) -> io::Result<Option<ProtocolMode>> {
        let deadline = Instant::now() + window;
        loop {
            if let Some(&first) =
                self.pending.iter().find(|b| !matches!(**b, b'\n' | b'\r' | b' ' | b'\t'))
            {
                return Ok(Some(if first == b'{' || first == b'M' {
                    ProtocolMode::Private
                } else {
                    ProtocolMode::Native
                }));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(None);
            }
            match self.rx.recv_timeout(deadline - now) {
                Ok(StreamEvent::Data(data)) => self.pending.extend_from_slice(&data),
                Ok(StreamEvent::Eof) => {
                    return if self.pending.is_empty() {
                        Ok(None)
                    } else {
                        Ok(Some(ProtocolMode::Native))
                    };
                }
                Ok(StreamEvent::Error(e)) => return Err(e),
                Err(mpsc::RecvTimeoutError::Timeout) => return Ok(None),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    fn drain_available(&mut self) -> io::Result<()> {
        self.pending.clear();
        self.pending_pos = 0;
        loop {
            match self.rx.try_recv() {
                Ok(StreamEvent::Data(_)) => continue,
                Ok(StreamEvent::Eof) => {
                    return Err(io::Error::new(ErrorKind::UnexpectedEof, "cc port closed"));
                }
                Ok(StreamEvent::Error(e)) => return Err(e),
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
            }
        }
    }

    fn push_front(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let mut combined = Vec::with_capacity(data.len() + self.pending.len() - self.pending_pos);
        combined.extend_from_slice(data);
        combined.extend_from_slice(&self.pending[self.pending_pos..]);
        self.pending = combined;
        self.pending_pos = 0;
    }

    fn recv_chunk(&mut self, timeout: Duration) -> io::Result<Option<Vec<u8>>> {
        if self.pending_pos < self.pending.len() {
            let data = self.pending[self.pending_pos..].to_vec();
            self.pending.clear();
            self.pending_pos = 0;
            return Ok(Some(data));
        }
        match self.rx.recv_timeout(timeout) {
            Ok(StreamEvent::Data(data)) => Ok(Some(data)),
            Ok(StreamEvent::Eof) => {
                Err(io::Error::new(ErrorKind::UnexpectedEof, "cc port closed"))
            }
            Ok(StreamEvent::Error(e)) => Err(e),
            Err(mpsc::RecvTimeoutError::Timeout) => Ok(None),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(None),
        }
    }
}

fn native_handshake(reader: &mut PortReader, writer: &mut File) -> io::Result<()> {
    const MAGIC: &[u8] = b"RON";
    reader.drain_available()?;
    let mut received: Vec<u8> = Vec::new();
    let mut resend_at = Instant::now();
    loop {
        if received.is_empty() && Instant::now() >= resend_at {
            writer.write_all(MAGIC)?;
            writer.flush()?;
            resend_at = Instant::now() + Duration::from_secs(2);
        }
        let wait = if received.is_empty() {
            resend_at.saturating_duration_since(Instant::now()).max(Duration::from_millis(1))
        } else {
            Duration::from_millis(500)
        };
        match reader.recv_chunk(wait)? {
            Some(data) => {
                received.extend_from_slice(&data);
                if received.len() >= MAGIC.len() {
                    if &received[..MAGIC.len()] == MAGIC {
                        let excess = received[MAGIC.len()..].to_vec();
                        reader.push_front(&excess);
                        return Ok(());
                    }
                    received.clear();
                    reader.drain_available()?;
                    resend_at = Instant::now() + Duration::from_millis(200);
                }
            }
            None => {
                if !received.is_empty() {
                    received.clear();
                    reader.drain_available()?;
                    resend_at = Instant::now() + Duration::from_millis(200);
                }
            }
        }
    }
}

impl Read for PortReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.pending_pos < self.pending.len() {
            let n = (self.pending.len() - self.pending_pos).min(buf.len());
            buf[..n].copy_from_slice(&self.pending[self.pending_pos..self.pending_pos + n]);
            self.pending_pos += n;
            return Ok(n);
        }
        self.pending.clear();
        self.pending_pos = 0;
        loop {
            match self.rx.recv_timeout(PORT_READ_TIMEOUT) {
                Ok(StreamEvent::Data(data)) => {
                    if data.is_empty() {
                        continue;
                    }
                    let n = data.len().min(buf.len());
                    buf[..n].copy_from_slice(&data[..n]);
                    if n < data.len() {
                        self.pending = data;
                        self.pending_pos = n;
                    }
                    return Ok(n);
                }
                Ok(StreamEvent::Eof) => return Ok(0),
                Ok(StreamEvent::Error(e)) => return Err(e),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(ErrorKind::TimedOut, "cc port read timed out"))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(0),
            }
        }
    }
}

fn parse_protocol(value: &str) -> Option<ProtocolMode> {
    match value {
        "auto" => Some(ProtocolMode::Auto),
        "native" => Some(ProtocolMode::Native),
        "private" => Some(ProtocolMode::Private),
        _ => None,
    }
}

fn serve_private(
    port_path: &str,
    daemon: &mut CcDaemon<r9_cc::runner::CommandExecutor>,
) -> ExitCode {
    loop {
        let file = match OpenOptions::new().read(true).write(true).open(port_path) {
            Ok(file) => file,
            Err(_) => {
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };
        let Ok(mut writer) = file.try_clone() else {
            thread::sleep(RECONNECT_DELAY);
            continue;
        };
        let mut reader = std::io::BufReader::with_capacity(8192, file);
        match daemon.run_stream(&mut reader, &mut writer) {
            Ok(_) => thread::sleep(RECONNECT_DELAY),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                thread::sleep(RECONNECT_DELAY);
            }
            Err(e) => {
                eprintln!("r9-cc: framing error on {port_path}: {e}");
                thread::sleep(RECONNECT_DELAY);
            }
        }
    }
}

fn serve_native_connection(
    agent: &NativeAgent<ProcessExecutor>,
    mut reader: PortReader,
    mut writer: File,
) -> io::Result<()> {
    native_handshake(&mut reader, &mut writer)?;
    agent.run_connection_after_ron(reader, writer)
}

fn serve_native(port_path: &str, agent: &NativeAgent<ProcessExecutor>) -> ExitCode {
    loop {
        let file = match OpenOptions::new().read(true).write(true).open(port_path) {
            Ok(file) => file,
            Err(_) => {
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };
        let Ok(writer) = file.try_clone() else {
            thread::sleep(RECONNECT_DELAY);
            continue;
        };
        let reader = PortReader::spawn(file);
        match serve_native_connection(agent, reader, writer) {
            Ok(()) => thread::sleep(RECONNECT_DELAY),
            Err(e) => {
                eprintln!("r9-cc: native session error on {port_path}: {e}");
                thread::sleep(RECONNECT_DELAY);
            }
        }
    }
}

fn serve_auto(
    port_path: &str,
    daemon: &mut CcDaemon<r9_cc::runner::CommandExecutor>,
    agent: &NativeAgent<ProcessExecutor>,
) -> ExitCode {
    loop {
        let file = match OpenOptions::new().read(true).write(true).open(port_path) {
            Ok(file) => file,
            Err(_) => {
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };
        let Ok(mut writer) = file.try_clone() else {
            thread::sleep(RECONNECT_DELAY);
            continue;
        };
        let mut reader = PortReader::spawn(file);
        let mode = match reader.probe(DETECT_WINDOW) {
            Ok(Some(mode)) => mode,
            Ok(None) => ProtocolMode::Native,
            Err(e) => {
                eprintln!("r9-cc: port probe error on {port_path}: {e}");
                thread::sleep(RECONNECT_DELAY);
                continue;
            }
        };
        let result: io::Result<()> = match mode {
            ProtocolMode::Private => {
                let mut buffered = io::BufReader::with_capacity(8192, reader);
                daemon.run_stream(&mut buffered, &mut writer).map(|_| ())
            }
            ProtocolMode::Native | ProtocolMode::Auto => {
                serve_native_connection(agent, reader, writer)
            }
        };
        match result {
            Ok(()) => thread::sleep(RECONNECT_DELAY),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                thread::sleep(RECONNECT_DELAY);
            }
            Err(e) => {
                eprintln!("r9-cc: session error on {port_path}: {e}");
                thread::sleep(RECONNECT_DELAY);
            }
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut port_path = String::from(DEFAULT_CC_PORT);
    let mut stage_root = PathBuf::from(DEFAULT_STAGE_ROOT);
    let mut protocol = ProtocolMode::Auto;
    let mut at = 0usize;
    while at < args.len() {
        match args[at].as_str() {
            "--help" | "-h" => {
                usage();
                return ExitCode::SUCCESS;
            }
            "--version" => {
                println!("r9-cc 0.1.0");
                return ExitCode::SUCCESS;
            }
            "--port" => {
                let Some(value) = args.get(at + 1) else {
                    usage();
                    return ExitCode::FAILURE;
                };
                port_path = value.clone();
                at += 2;
            }
            "--stage-root" => {
                let Some(value) = args.get(at + 1) else {
                    usage();
                    return ExitCode::FAILURE;
                };
                stage_root = PathBuf::from(value);
                at += 2;
            }
            "--protocol" => {
                let Some(value) = args.get(at + 1) else {
                    usage();
                    return ExitCode::FAILURE;
                };
                let Some(parsed) = parse_protocol(value) else {
                    eprintln!("r9-cc: invalid protocol {value}");
                    usage();
                    return ExitCode::FAILURE;
                };
                protocol = parsed;
                at += 2;
            }
            other if other.starts_with('-') => {
                eprintln!("r9-cc: unknown flag {other}");
                usage();
                return ExitCode::FAILURE;
            }
            other => {
                port_path = String::from(other);
                at += 1;
            }
        }
    }

    if let Err(e) = fs::create_dir_all(stage_root.join("files")) {
        eprintln!("r9-cc: create {} failed: {e}", stage_root.display());
        return ExitCode::FAILURE;
    }

    let mut daemon = CcDaemon::new(stage_root.clone()).with_port_path(port_path.clone());
    let agent = NativeAgent::new(stage_root, ProcessExecutor);
    match protocol {
        ProtocolMode::Private => serve_private(&port_path, &mut daemon),
        ProtocolMode::Native => serve_native(&port_path, &agent),
        ProtocolMode::Auto => serve_auto(&port_path, &mut daemon, &agent),
    }
}
