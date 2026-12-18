//! `compilerprobe` — deterministic stress checks for the OS paths `rustc`,
//! `cargo` and `rust-lld` depend on.

#![forbid(unsafe_code)]

use std::fmt;
use std::path::PathBuf;

pub const CHECK_NAMES: &[&str] =
    &["argv-stress", "path-lookup", "stack-stress", "heap-pipe-stress"];

pub const ARGV_STRESS_COUNT: usize = 256;
pub const ARGV_EXTERN_COUNT: usize = 4;
pub const ARGV_EXTERN_LEN: usize = 2048;

pub const PATH_LOOKUP_MARKER: &str = "compilerprobe-path-lookup-marker-7c1f";

pub const STACK_THREADS: usize = 4;
pub const STACK_SIZE_BYTES: usize = 8 * 1024 * 1024;
pub const STACK_FRAME_BYTES: usize = 16 * 1024;
pub const STACK_DEPTH: usize = 320;
pub const STACK_LARGE_SIZE_BYTES: usize = 16 * 1024 * 1024;
pub const STACK_LARGE_DEPTH: usize = 512;

pub const HEAP_WORKERS: usize = 4;
pub const HEAP_MIB_PER_WORKER: usize = 16;
pub const DIAG_LINES_PER_STREAM: usize = 384;
pub const DIAG_PAYLOAD_BYTES: usize = 768;
pub const HEAP_BLOCK_BYTES: usize = 4096;
pub const WORKER_MAX_HEAP_MIB: usize = 256;
pub const WORKER_MAX_LINES: usize = 100_000;

pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Invocation {
    Run(Vec<&'static str>),
    ArgvChild(Vec<String>),
    Worker { id: usize, heap_mib: usize, lines: usize },
    List,
    Invalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagStream {
    Stdout,
    Stderr,
}

impl DiagStream {
    pub fn as_str(self) -> &'static str {
        match self {
            DiagStream::Stdout => "stdout",
            DiagStream::Stderr => "stderr",
        }
    }

    pub fn marker(self) -> &'static str {
        match self {
            DiagStream::Stdout => "CP-STDOUT",
            DiagStream::Stderr => "CP-STDERR",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "stdout" => Some(DiagStream::Stdout),
            "stderr" => Some(DiagStream::Stderr),
            _ => None,
        }
    }
}

impl fmt::Display for DiagStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgsSummary {
    pub count: usize,
    pub bytes: usize,
    pub digest: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagStreamStats {
    pub lines: usize,
    pub bytes: usize,
    pub digest: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDiag<'a> {
    pub worker_id: usize,
    pub stream: DiagStream,
    pub marker: &'a str,
    pub seq: usize,
    pub len: usize,
    pub checksum: u64,
    pub payload: &'a str,
}

pub fn parse_invocation(args: &[String]) -> Invocation {
    let Some(first) = args.first() else {
        return Invocation::Run(CHECK_NAMES.to_vec());
    };
    match first.as_str() {
        "argv-child" => Invocation::ArgvChild(args[1..].to_vec()),
        "worker" => parse_worker_invocation(&args[1..]),
        "--list" | "list" => Invocation::List,
        _ => {
            let mut checks = Vec::new();
            for arg in args {
                let Some(name) = CHECK_NAMES.iter().find(|name| **name == arg.as_str()) else {
                    return Invocation::Invalid(format!("unknown argument {arg:?}"));
                };
                if checks.contains(name) {
                    return Invocation::Invalid(format!("duplicate check {arg:?}"));
                }
                checks.push(*name);
            }
            Invocation::Run(checks)
        }
    }
}

fn parse_worker_invocation(rest: &[String]) -> Invocation {
    if rest.is_empty() {
        return Invocation::Invalid("worker: missing id".to_string());
    }
    if rest.len() > 3 {
        return Invocation::Invalid(format!("worker: too many arguments ({})", rest.len()));
    }
    let id = match rest[0].parse::<usize>() {
        Ok(id) if id < HEAP_WORKERS => id,
        Ok(id) => {
            return Invocation::Invalid(format!("worker: id {id} out of range 0..{HEAP_WORKERS}"));
        }
        Err(_) => return Invocation::Invalid(format!("worker: invalid id {:?}", rest[0])),
    };
    let heap_mib = match rest.get(1) {
        None => HEAP_MIB_PER_WORKER,
        Some(text) => match text.parse::<usize>() {
            Ok(n) if (1..=WORKER_MAX_HEAP_MIB).contains(&n) => n,
            _ => {
                return Invocation::Invalid(format!(
                    "worker: invalid heap MiB {text:?} (want 1..={WORKER_MAX_HEAP_MIB})"
                ));
            }
        },
    };
    let lines = match rest.get(2) {
        None => DIAG_LINES_PER_STREAM,
        Some(text) => match text.parse::<usize>() {
            Ok(n) if (1..=WORKER_MAX_LINES).contains(&n) => n,
            _ => {
                return Invocation::Invalid(format!(
                    "worker: invalid line count {text:?} (want 1..={WORKER_MAX_LINES})"
                ));
            }
        },
    };
    Invocation::Worker { id, heap_mib, lines }
}

pub fn worker_args(id: usize, heap_mib: usize, lines: usize) -> Vec<String> {
    vec!["worker".to_string(), id.to_string(), heap_mib.to_string(), lines.to_string()]
}

pub fn resolve_self_path(current_exe: Result<PathBuf, String>, argv0: Option<&str>) -> PathBuf {
    let usable = |path: &PathBuf| path.is_absolute() || path.components().count() > 1;
    if let Ok(path) = current_exe
        && usable(&path)
    {
        return path;
    }
    if let Some(argv0) = argv0 {
        let path = PathBuf::from(argv0);
        if usable(&path) {
            return path;
        }
    }
    PathBuf::from("/bin/compilerprobe")
}

pub fn hash_bytes(mut state: u64, bytes: &[u8]) -> u64 {
    for &byte in bytes {
        state ^= byte as u64;
        state = state.wrapping_mul(FNV_PRIME);
    }
    state
}

pub fn hash_u64(state: u64, value: u64) -> u64 {
    hash_bytes(state, &value.to_le_bytes())
}

pub fn hex_u64(value: u64) -> String {
    format!("{value:016x}")
}

pub fn checksum_update(mut state: u64, data: &[u8]) -> u64 {
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let word = u64::from_le_bytes([
            chunk[0], chunk[1], chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7],
        ]);
        state ^= word;
        state = state.wrapping_mul(FNV_PRIME);
    }
    for &byte in chunks.remainder() {
        state ^= byte as u64;
        state = state.wrapping_mul(FNV_PRIME);
    }
    state
}

pub fn checksum_bytes(data: &[u8]) -> u64 {
    checksum_update(FNV_OFFSET, data)
}

pub fn mix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

pub fn argv_stress_args() -> Vec<String> {
    const FILL: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut args = Vec::with_capacity(ARGV_STRESS_COUNT);
    for index in 0..ARGV_EXTERN_COUNT {
        let mut arg = format!("--extern=crate{index}=/target/debug/deps/libcrate{index}-");
        let mut n = 0usize;
        while arg.len() < ARGV_EXTERN_LEN {
            let byte = FILL[(index * 7 + n) % FILL.len()];
            arg.push(byte as char);
            n += 1;
        }
        debug_assert_eq!(arg.len(), ARGV_EXTERN_LEN);
        args.push(arg);
    }
    let specials = [
        "",
        "sp ace",
        "tab\tseparated",
        "quote\"and'single",
        "back\\slash",
        "dollar$var",
        "unicode-λ-日本語",
        "line\nbreak",
        "--json={\"diagnostic\":\"ok\"}",
    ];
    for special in specials {
        if args.len() < ARGV_STRESS_COUNT {
            args.push(special.to_string());
        }
    }
    let mut index = args.len();
    while args.len() < ARGV_STRESS_COUNT {
        args.push(format!(
            "--arg-{index:03}?id={index}&payload=compilerprobe-argv-stress-{:016x}",
            mix64(index as u64)
        ));
        index += 1;
    }
    debug_assert_eq!(args.len(), ARGV_STRESS_COUNT);
    args
}

pub fn args_digest(args: &[String]) -> u64 {
    let mut state = hash_u64(FNV_OFFSET, args.len() as u64);
    for arg in args {
        state = hash_u64(state, arg.len() as u64);
        state = hash_bytes(state, arg.as_bytes());
    }
    state
}

pub fn args_summary(args: &[String]) -> ArgsSummary {
    ArgsSummary {
        count: args.len(),
        bytes: args.iter().map(String::len).sum(),
        digest: args_digest(args),
    }
}

pub fn compare_args(expected: &[String], got: &[String]) -> Result<ArgsSummary, String> {
    let max = expected.len().max(got.len());
    for index in 0..max {
        match (expected.get(index), got.get(index)) {
            (Some(want), Some(got)) => {
                let want_bytes = want.as_bytes();
                let got_bytes = got.as_bytes();
                if want_bytes != got_bytes {
                    let first = want_bytes
                        .iter()
                        .zip(got_bytes.iter())
                        .position(|(a, b)| a != b)
                        .unwrap_or(want_bytes.len().min(got_bytes.len()));
                    return Err(format!(
                        "argument {index}: mismatch at byte {first} (want {} bytes, got {} bytes): want {} got {}",
                        want_bytes.len(),
                        got_bytes.len(),
                        preview_bytes(want_bytes, first),
                        preview_bytes(got_bytes, first),
                    ));
                }
            }
            (Some(want), None) => {
                return Err(format!(
                    "argument {index}: missing (want {} bytes): want {}",
                    want.len(),
                    preview_bytes(want.as_bytes(), 0),
                ));
            }
            (None, Some(got)) => {
                return Err(format!(
                    "argument {index}: unexpected (got {} bytes): got {}",
                    got.len(),
                    preview_bytes(got.as_bytes(), 0),
                ));
            }
            (None, None) => {}
        }
    }
    Ok(args_summary(got))
}

fn preview_bytes(bytes: &[u8], focus: usize) -> String {
    let len = bytes.len();
    let center = focus.min(len);
    let start = center.saturating_sub(12);
    let end = center.saturating_add(20).min(len);
    let mut out = String::from("\"");
    if start > 0 {
        out.push_str("...");
    }
    for &byte in &bytes[start..end] {
        match byte {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x20..=0x7e => out.push(byte as char),
            _ => out.push_str(&format!("\\x{byte:02x}")),
        }
    }
    if end < len {
        out.push_str("...");
    }
    out.push('"');
    out
}

pub fn argv_child_success_line(summary: &ArgsSummary) -> String {
    format!(
        "compilerprobe: argv-child PASS args={} bytes={} digest={}",
        summary.count,
        summary.bytes,
        hex_u64(summary.digest)
    )
}

pub fn argv_child_mismatch_line(reason: &str) -> String {
    format!("compilerprobe: argv-child FAIL {reason}")
}

pub fn path_lookup_expected_stdout() -> String {
    format!("{PATH_LOOKUP_MARKER}\n")
}

pub fn verify_path_lookup_output(
    exit_code: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> Result<(), String> {
    if exit_code != Some(0) {
        return Err(format!("echo exit code was {exit_code:?}, want Some(0)"));
    }
    let want = path_lookup_expected_stdout();
    if stdout != want.as_bytes() {
        return Err(format!(
            "echo stdout was {} ({} bytes), want {} ({} bytes)",
            preview_bytes(stdout, 0),
            stdout.len(),
            preview_bytes(want.as_bytes(), 0),
            want.len(),
        ));
    }
    if !stderr.is_empty() {
        return Err(format!(
            "echo stderr was {} ({} bytes), want empty",
            preview_bytes(stderr, 0),
            stderr.len(),
        ));
    }
    Ok(())
}

pub fn fill_stack_frame(buf: &mut [u8], seed: u64, level: usize) {
    let mut state =
        mix64(seed ^ (level as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0x7374_6163_6b66_726d);
    if state == 0 {
        state = 1;
    }
    for chunk in buf.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&bytes[..n]);
    }
}

pub fn combine_stack_hash(level: u64, frame_hash: u64, child: u64, intact: bool) -> u64 {
    let mut state = 0x243f_6a88_85a3_0813;
    state = hash_u64(state, level);
    state = hash_u64(state, frame_hash);
    state = hash_u64(state, child);
    hash_u64(state, u64::from(intact))
}

pub fn stack_seed(index: usize) -> u64 {
    0x5354_4143_4b5f_0000u64 ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

#[inline(never)]
pub fn stack_descend(level: usize, seed: u64) -> u64 {
    let mut buf = [0u8; STACK_FRAME_BYTES];
    fill_stack_frame(&mut buf, seed, level);
    let before = checksum_bytes(std::hint::black_box(&buf[..]));
    let child = if level == 0 { 0 } else { std::hint::black_box(stack_descend(level - 1, seed)) };
    let after = checksum_bytes(std::hint::black_box(&buf[..]));
    combine_stack_hash(level as u64, before, child, after == before)
}

pub fn expected_stack_checksum(seed: u64, depth: usize) -> u64 {
    let mut frame = vec![0u8; STACK_FRAME_BYTES];
    let mut child = 0u64;
    for level in 0..=depth {
        fill_stack_frame(&mut frame, seed, level);
        let frame_hash = checksum_bytes(&frame);
        child = combine_stack_hash(level as u64, frame_hash, child, true);
    }
    child
}

pub fn heap_pattern_block(worker_id: usize) -> Vec<u8> {
    let mut block = vec![0u8; HEAP_BLOCK_BYTES];
    let mut state =
        mix64(0x6865_6170_7061_7474u64 ^ (worker_id as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    if state == 0 {
        state = 1;
    }
    for chunk in block.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let bytes = state.to_le_bytes();
        let n = chunk.len();
        chunk.copy_from_slice(&bytes[..n]);
    }
    block
}

pub fn fill_heap(buf: &mut [u8], worker_id: usize) {
    let block = heap_pattern_block(worker_id);
    for chunk in buf.chunks_mut(block.len()) {
        let n = chunk.len();
        chunk.copy_from_slice(&block[..n]);
    }
}

pub fn verify_heap(buf: &[u8], worker_id: usize) -> Result<u64, String> {
    let block = heap_pattern_block(worker_id);
    let mut state = FNV_OFFSET;
    let mut offset = 0usize;
    for chunk in buf.chunks(block.len()) {
        let n = chunk.len();
        let expected = &block[..n];
        if chunk != expected {
            let bad = chunk.iter().zip(expected.iter()).position(|(a, b)| a != b).unwrap_or(0);
            return Err(format!(
                "heap pattern mismatch at byte {}: want {:#04x} got {:#04x}",
                offset + bad,
                expected[bad],
                chunk[bad],
            ));
        }
        state = checksum_update(state, chunk);
        offset += n;
    }
    Ok(state)
}

pub fn expected_heap_checksum(worker_id: usize, bytes: usize) -> u64 {
    let block = heap_pattern_block(worker_id);
    let mut state = FNV_OFFSET;
    let mut remaining = bytes;
    while remaining > 0 {
        let n = remaining.min(block.len());
        state = checksum_update(state, &block[..n]);
        remaining -= n;
    }
    state
}

const DIAG_ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";

pub fn diag_payload(worker_id: usize, stream: DiagStream, seq: usize) -> String {
    let stream_mix = match stream {
        DiagStream::Stdout => 0x5354_444f_5554u64,
        DiagStream::Stderr => 0x5354_4445_5252u64,
    };
    let mut state = mix64(
        0x6469_6167_0000_0000u64
            ^ (worker_id as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
            ^ stream_mix
            ^ (seq as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9),
    );
    if state == 0 {
        state = 1;
    }
    let mut out = String::with_capacity(DIAG_PAYLOAD_BYTES);
    for _ in 0..DIAG_PAYLOAD_BYTES {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        let value = state.wrapping_mul(0x2545_f6c3_f1a5_b1b7);
        out.push(DIAG_ALPHABET[(value % DIAG_ALPHABET.len() as u64) as usize] as char);
    }
    out
}

pub fn diag_checksum(worker_id: usize, stream: DiagStream, seq: usize, payload: &str) -> u64 {
    let mut state = FNV_OFFSET;
    state = hash_u64(state, worker_id as u64);
    let marker = stream.marker();
    state = hash_u64(state, marker.len() as u64);
    state = hash_bytes(state, marker.as_bytes());
    state = hash_u64(state, seq as u64);
    state = hash_u64(state, payload.len() as u64);
    hash_bytes(state, payload.as_bytes())
}

pub fn diag_line(worker_id: usize, stream: DiagStream, seq: usize) -> String {
    let payload = diag_payload(worker_id, stream, seq);
    let checksum = diag_checksum(worker_id, stream, seq, &payload);
    format!(
        "{{\"kind\":\"diagnostic\",\"worker\":{worker_id},\"stream\":\"{}\",\"marker\":\"{}\",\"seq\":{seq},\"len\":{},\"checksum\":\"{}\",\"payload\":\"{}\"}}",
        stream.as_str(),
        stream.marker(),
        payload.len(),
        hex_u64(checksum),
        payload,
    )
}

fn unquote_diag_value(raw: &str) -> Result<&str, String> {
    let inner = raw
        .strip_prefix('"')
        .and_then(|text| text.strip_suffix('"'))
        .ok_or_else(|| format!("expected quoted string, got {raw:?}"))?;
    if inner.contains('\\') || inner.contains('"') {
        return Err("escaped characters are not supported".to_string());
    }
    Ok(inner)
}

pub fn parse_diag_line(line: &str) -> Result<ParsedDiag<'_>, String> {
    let body = line
        .strip_prefix('{')
        .and_then(|text| text.strip_suffix('}'))
        .ok_or_else(|| "line is not a brace-delimited object".to_string())?;
    let (fields, payload_quoted) =
        body.split_once(",\"payload\":\"").ok_or_else(|| "line lacks payload field".to_string())?;
    let payload = payload_quoted
        .strip_suffix('"')
        .ok_or_else(|| "payload is not a quoted string".to_string())?;
    if payload.bytes().any(|byte| !(byte.is_ascii_lowercase() || byte.is_ascii_digit())) {
        return Err("payload holds unexpected bytes".to_string());
    }
    let pairs: Vec<(&str, &str)> = fields
        .split(',')
        .map(|field| field.split_once(':').ok_or_else(|| format!("malformed field {field:?}")))
        .collect::<Result<_, String>>()?;
    const KEYS: [&str; 7] = [
        "\"kind\"",
        "\"worker\"",
        "\"stream\"",
        "\"marker\"",
        "\"seq\"",
        "\"len\"",
        "\"checksum\"",
    ];
    if pairs.len() != KEYS.len() {
        return Err(format!("expected {} fields, got {}", KEYS.len(), pairs.len()));
    }
    for (index, (key, _)) in pairs.iter().enumerate() {
        if *key != KEYS[index] {
            return Err(format!("field {index} is {key:?}, want {:?}", KEYS[index]));
        }
    }
    let kind = unquote_diag_value(pairs[0].1)?;
    if kind != "diagnostic" {
        return Err(format!("kind is {kind:?}, want \"diagnostic\""));
    }
    let worker_id = pairs[1]
        .1
        .parse::<usize>()
        .map_err(|_| format!("worker is not a number: {:?}", pairs[1].1))?;
    let stream_name = unquote_diag_value(pairs[2].1)?;
    let stream =
        DiagStream::parse(stream_name).ok_or_else(|| format!("unknown stream {stream_name:?}"))?;
    let marker = unquote_diag_value(pairs[3].1)?;
    if marker != stream.marker() {
        return Err(format!("marker {marker:?} does not match stream {stream}"));
    }
    let seq = pairs[4]
        .1
        .parse::<usize>()
        .map_err(|_| format!("seq is not a number: {:?}", pairs[4].1))?;
    let len = pairs[5]
        .1
        .parse::<usize>()
        .map_err(|_| format!("len is not a number: {:?}", pairs[5].1))?;
    if len != payload.len() {
        return Err(format!("len is {len}, payload has {} bytes", payload.len()));
    }
    let checksum_text = unquote_diag_value(pairs[6].1)?;
    if checksum_text.len() != 16 {
        return Err(format!("checksum is not 16 hex digits: {checksum_text:?}"));
    }
    let checksum = u64::from_str_radix(checksum_text, 16)
        .map_err(|_| format!("checksum is not hex: {checksum_text:?}"))?;
    let want_checksum = diag_checksum(worker_id, stream, seq, payload);
    if checksum != want_checksum {
        return Err(format!("checksum {checksum:016x}, want {want_checksum:016x}"));
    }
    Ok(ParsedDiag { worker_id, stream, marker, seq, len, checksum, payload })
}

pub fn validate_diag_stream(
    data: &[u8],
    expected_worker: usize,
    expected_stream: DiagStream,
    expected_lines: usize,
) -> Result<DiagStreamStats, String> {
    let text =
        std::str::from_utf8(data).map_err(|error| format!("stream is not UTF-8: {error}"))?;
    let lines: Vec<&str> = if expected_lines == 0 {
        if !text.is_empty() {
            return Err(format!("expected 0 lines, got {} bytes", data.len()));
        }
        Vec::new()
    } else {
        let body = text
            .strip_suffix('\n')
            .ok_or_else(|| "stream does not end with a newline".to_string())?;
        body.split('\n').collect()
    };
    if lines.len() != expected_lines {
        return Err(format!("expected {expected_lines} lines, got {}", lines.len()));
    }
    let mut digest = FNV_OFFSET;
    let mut bytes = 0usize;
    for (seq, line) in lines.iter().enumerate() {
        let parsed = parse_diag_line(line).map_err(|error| format!("line {seq}: {error}"))?;
        if parsed.worker_id != expected_worker {
            return Err(format!("line {seq}: worker {} want {expected_worker}", parsed.worker_id));
        }
        if parsed.stream != expected_stream {
            return Err(format!("line {seq}: stream {} want {expected_stream}", parsed.stream));
        }
        if parsed.marker != expected_stream.marker() {
            return Err(format!(
                "line {seq}: marker {:?} want {:?}",
                parsed.marker,
                expected_stream.marker()
            ));
        }
        if parsed.seq != seq {
            return Err(format!("line {seq}: seq {} out of order", parsed.seq));
        }
        let want_line = diag_line(expected_worker, expected_stream, seq);
        if *line != want_line {
            let first = line
                .as_bytes()
                .iter()
                .zip(want_line.as_bytes().iter())
                .position(|(a, b)| a != b)
                .unwrap_or(line.len().min(want_line.len()));
            return Err(format!(
                "line {seq}: byte {first} differs (want {} bytes, got {} bytes)",
                want_line.len(),
                line.len(),
            ));
        }
        bytes += line.len() + 1;
        digest = hash_bytes(digest, line.as_bytes());
        digest = hash_bytes(digest, b"\n");
    }
    Ok(DiagStreamStats { lines: expected_lines, bytes, digest })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> String {
        text.to_string()
    }

    fn diag_stream_bytes(worker_id: usize, stream: DiagStream, lines: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for seq in 0..lines {
            bytes.extend_from_slice(diag_line(worker_id, stream, seq).as_bytes());
            bytes.push(b'\n');
        }
        bytes
    }

    #[test]
    fn invocation_parses_defaults_and_check_selection() {
        assert_eq!(parse_invocation(&[]), Invocation::Run(CHECK_NAMES.to_vec()));
        assert_eq!(parse_invocation(&[s("argv-stress")]), Invocation::Run(vec!["argv-stress"]));
        assert_eq!(
            parse_invocation(&[s("heap-pipe-stress"), s("stack-stress")]),
            Invocation::Run(vec!["heap-pipe-stress", "stack-stress"])
        );
        assert_eq!(parse_invocation(&[s("--list")]), Invocation::List);
        assert_eq!(parse_invocation(&[s("list")]), Invocation::List);
        assert!(matches!(
            parse_invocation(&[s("nope")]),
            Invocation::Invalid(reason) if reason.contains("nope")
        ));
        assert!(matches!(
            parse_invocation(&[s("stack-stress"), s("stack-stress")]),
            Invocation::Invalid(reason) if reason.contains("duplicate")
        ));
    }

    #[test]
    fn invocation_argv_child_and_worker_round_trip() {
        let raw = vec![s("argv-child"), s("--extern=a"), s(""), s("two words")];
        assert_eq!(
            parse_invocation(&raw),
            Invocation::ArgvChild(vec![s("--extern=a"), s(""), s("two words")])
        );

        let args = worker_args(2, 16, 384);
        assert_eq!(args, vec![s("worker"), s("2"), s("16"), s("384")]);
        assert_eq!(parse_invocation(&args), Invocation::Worker { id: 2, heap_mib: 16, lines: 384 });
        assert_eq!(
            parse_invocation(&[s("worker"), s("3")]),
            Invocation::Worker {
                id: 3,
                heap_mib: HEAP_MIB_PER_WORKER,
                lines: DIAG_LINES_PER_STREAM,
            }
        );
        assert!(matches!(parse_invocation(&[s("worker")]), Invocation::Invalid(_)));
        assert!(matches!(parse_invocation(&[s("worker"), s("99")]), Invocation::Invalid(_)));
        assert!(matches!(parse_invocation(&[s("worker"), s("0"), s("0")]), Invocation::Invalid(_)));
        assert!(matches!(
            parse_invocation(&[s("worker"), s("0"), s("16"), s("0")]),
            Invocation::Invalid(_)
        ));
    }

    #[test]
    fn self_path_resolution_prefers_a_usable_path() {
        assert_eq!(
            resolve_self_path(Ok(PathBuf::from("/bin/compilerprobe")), None),
            PathBuf::from("/bin/compilerprobe")
        );
        assert_eq!(
            resolve_self_path(Ok(PathBuf::from("./compilerprobe")), None),
            PathBuf::from("./compilerprobe")
        );
        assert_eq!(
            resolve_self_path(Ok(PathBuf::from("compilerprobe")), Some("/tmp/cp")),
            PathBuf::from("/tmp/cp")
        );
        assert_eq!(
            resolve_self_path(Ok(PathBuf::from("compilerprobe")), Some("compilerprobe")),
            PathBuf::from("/bin/compilerprobe")
        );
        assert_eq!(
            resolve_self_path(Err("no current exe".into()), Some("/bin/compilerprobe")),
            PathBuf::from("/bin/compilerprobe")
        );
        assert_eq!(
            resolve_self_path(Err("no current exe".into()), Some("compilerprobe")),
            PathBuf::from("/bin/compilerprobe")
        );
    }

    #[test]
    fn argv_stress_args_are_deterministic_and_shaped() {
        let a = argv_stress_args();
        let b = argv_stress_args();
        assert_eq!(a, b);
        assert_eq!(a.len(), ARGV_STRESS_COUNT);
        let externs: Vec<&String> = a
            .iter()
            .filter(|arg| arg.len() == ARGV_EXTERN_LEN && arg.starts_with("--extern="))
            .collect();
        assert_eq!(externs.len(), ARGV_EXTERN_COUNT);
        for arg in &externs {
            assert_eq!(arg.len(), ARGV_EXTERN_LEN);
        }
        assert!(a.iter().any(|arg| arg.is_empty()));
        assert!(a.iter().any(|arg| arg.as_str() == "sp ace"));
        assert!(a.iter().any(|arg| arg.contains('\n')));
        assert!(a.iter().any(|arg| arg.contains('λ')));
        let summary = args_summary(&a);
        assert_eq!(summary.count, ARGV_STRESS_COUNT);
        assert_eq!(summary.bytes, a.iter().map(String::len).sum::<usize>());
        assert_eq!(summary.digest, args_digest(&a));
        assert_eq!(hex_u64(summary.digest).len(), 16);
    }

    #[test]
    fn compare_args_reports_exact_mismatch() {
        let expected = argv_stress_args();
        let summary = compare_args(&expected, &expected).unwrap();
        assert_eq!(summary, args_summary(&expected));

        let mut got = expected.clone();
        got[0].push('!');
        let err = compare_args(&expected, &got).unwrap_err();
        assert!(err.contains("argument 0: mismatch at byte 2048"), "{err}");

        let mut got = expected.clone();
        let mut bytes = got[0].clone().into_bytes();
        bytes[10] = b'Z';
        got[0] = String::from_utf8(bytes).unwrap();
        let err = compare_args(&expected, &got).unwrap_err();
        assert!(err.contains("argument 0: mismatch at byte 10"), "{err}");

        let mut short = expected.clone();
        short.pop();
        let err = compare_args(&expected, &short).unwrap_err();
        assert!(err.contains("argument 255: missing"), "{err}");

        let mut long = expected.clone();
        long.push(s("extra"));
        let err = compare_args(&expected, &long).unwrap_err();
        assert!(err.contains("argument 256: unexpected"), "{err}");

        let mut changed = expected.clone();
        changed[7] = s("different");
        assert_ne!(args_summary(&expected).digest, args_summary(&changed).digest);
    }

    #[test]
    fn argv_child_lines_are_structured() {
        let summary = args_summary(&argv_stress_args());
        let line = argv_child_success_line(&summary);
        assert_eq!(
            line,
            format!(
                "compilerprobe: argv-child PASS args={} bytes={} digest={}",
                ARGV_STRESS_COUNT,
                summary.bytes,
                hex_u64(summary.digest)
            )
        );
        assert_eq!(
            argv_child_mismatch_line("argument 1: mismatch"),
            "compilerprobe: argv-child FAIL argument 1: mismatch"
        );
    }

    #[test]
    fn path_lookup_verification_checks_code_streams_and_bytes() {
        let expected = path_lookup_expected_stdout();
        assert_eq!(expected, format!("{PATH_LOOKUP_MARKER}\n"));
        assert!(verify_path_lookup_output(Some(0), expected.as_bytes(), b"").is_ok());
        assert!(verify_path_lookup_output(Some(1), expected.as_bytes(), b"").is_err());
        assert!(verify_path_lookup_output(Some(0), b"wrong\n", b"").is_err());
        assert!(verify_path_lookup_output(Some(0), expected.as_bytes(), b"err").is_err());
    }

    #[test]
    fn stack_small_descent_matches_pure_expected_checksum() {
        for seed in [stack_seed(0), stack_seed(3), 0x1234_5678_9abc_def0] {
            assert_eq!(stack_descend(2, seed), expected_stack_checksum(seed, 2));
        }
        assert_eq!(stack_descend(2, stack_seed(0)), stack_descend(2, stack_seed(0)));
        assert_ne!(stack_descend(1, stack_seed(0)), stack_descend(1, stack_seed(1)));
        let mut frame = vec![0u8; 128];
        fill_stack_frame(&mut frame, stack_seed(0), 5);
        let first = frame.clone();
        fill_stack_frame(&mut frame, stack_seed(0), 5);
        assert_eq!(frame, first);
        assert!(frame.iter().any(|&b| b != 0));
    }

    #[test]
    fn heap_pattern_fill_verify_and_checksum() {
        const LEN: usize = 5000;
        let mut buf = vec![0u8; LEN];
        fill_heap(&mut buf, 3);
        let checksum = verify_heap(&buf, 3).unwrap();
        assert_eq!(checksum, checksum_bytes(&buf));
        assert_eq!(checksum, expected_heap_checksum(3, LEN));
        assert_ne!(checksum, expected_heap_checksum(2, LEN));

        let mut corrupt = buf.clone();
        corrupt[HEAP_BLOCK_BYTES] ^= 0xff;
        let err = verify_heap(&corrupt, 3).unwrap_err();
        assert!(err.contains("byte 4096"), "{err}");
    }

    #[test]
    fn diag_lines_parse_and_carry_markers_length_and_checksum() {
        let line = diag_line(2, DiagStream::Stdout, 7);
        assert!(line.starts_with(
            "{\"kind\":\"diagnostic\",\"worker\":2,\"stream\":\"stdout\",\"marker\":\"CP-STDOUT\""
        ));
        assert!(line.contains("\"len\":768"));
        let parsed = parse_diag_line(&line).unwrap();
        assert_eq!(parsed.worker_id, 2);
        assert_eq!(parsed.stream, DiagStream::Stdout);
        assert_eq!(parsed.marker, "CP-STDOUT");
        assert_eq!(parsed.seq, 7);
        assert_eq!(parsed.len, DIAG_PAYLOAD_BYTES);
        assert_eq!(parsed.payload.len(), DIAG_PAYLOAD_BYTES);
        assert_eq!(parsed.checksum, diag_checksum(2, DiagStream::Stdout, 7, parsed.payload));
        assert!(parsed.payload.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()));

        let stderr_line = diag_line(2, DiagStream::Stderr, 7);
        assert_ne!(line, stderr_line);
        assert!(stderr_line.contains("\"stream\":\"stderr\""));
        assert!(stderr_line.contains("\"marker\":\"CP-STDERR\""));
        assert_eq!(line, diag_line(2, DiagStream::Stdout, 7));
    }

    #[test]
    fn validate_diag_stream_accepts_exact_streams_and_rejects_damage() {
        let lines = 8;
        for (worker, stream) in [
            (0, DiagStream::Stdout),
            (0, DiagStream::Stderr),
            (3, DiagStream::Stdout),
            (3, DiagStream::Stderr),
        ] {
            let bytes = diag_stream_bytes(worker, stream, lines);
            let stats = validate_diag_stream(&bytes, worker, stream, lines).unwrap();
            assert_eq!(stats.lines, lines);
            assert_eq!(stats.bytes, bytes.len());
            assert_eq!(stats, validate_diag_stream(&bytes, worker, stream, lines).unwrap());
        }

        let bytes = diag_stream_bytes(1, DiagStream::Stdout, lines);
        let mut corrupt = bytes.clone();
        let pos = corrupt.len() - 20;
        corrupt[pos] = if corrupt[pos] == b'a' { b'b' } else { b'a' };
        let err = validate_diag_stream(&corrupt, 1, DiagStream::Stdout, lines).unwrap_err();
        assert!(err.contains("line 7"), "{err}");

        let mut truncated = bytes.clone();
        truncated.pop();
        assert!(validate_diag_stream(&truncated, 1, DiagStream::Stdout, lines).is_err());

        let mut missing = bytes.clone();
        let first_end = missing.iter().position(|&b| b == b'\n').unwrap();
        missing.drain(..=first_end);
        assert!(validate_diag_stream(&missing, 1, DiagStream::Stdout, lines).is_err());

        let stderr_bytes = diag_stream_bytes(1, DiagStream::Stderr, lines);
        let err = validate_diag_stream(&stderr_bytes, 1, DiagStream::Stdout, lines).unwrap_err();
        assert!(err.contains("line 0"), "{err}");

        let err = validate_diag_stream(&bytes, 2, DiagStream::Stdout, lines).unwrap_err();
        assert!(err.contains("line 0"), "{err}");

        let mut extra = bytes.clone();
        extra.extend_from_slice(diag_line(1, DiagStream::Stdout, lines).as_bytes());
        extra.push(b'\n');
        assert!(validate_diag_stream(&extra, 1, DiagStream::Stdout, lines).is_err());
    }

    #[test]
    fn parse_diag_rejects_malformed_lines() {
        let line = diag_line(0, DiagStream::Stdout, 0);
        assert!(parse_diag_line("").is_err());
        assert!(parse_diag_line(&line[..line.len() - 1]).is_err());
        let bad_marker = line.replace("\"CP-STDOUT\"", "\"CP-STDERR\"");
        assert!(parse_diag_line(&bad_marker).is_err());
        let checksum_at = line.find("\"checksum\":\"").unwrap() + 12;
        let mut bad_checksum = line.clone();
        bad_checksum.replace_range(checksum_at..checksum_at + 4, "0000");
        assert!(parse_diag_line(&bad_checksum).is_err());
        let bad_len = line.replace("\"len\":768", "\"len\":769");
        assert!(parse_diag_line(&bad_len).is_err());
        let bad_kind = line.replace("\"diagnostic\"", "\"other\"");
        assert!(parse_diag_line(&bad_kind).is_err());
    }
}
