//! `migwork` — guest verification workload for live process migration.
#![forbid(unsafe_code)]

use std::cell::Cell;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
const HEAP_LEN: usize = 32_768;
const STACK_LEN: usize = 64;

fn fnv_u64(hash: &mut u64, value: u64) {
    for byte in value.to_le_bytes() {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(FNV_PRIME);
    }
}

struct ComputeState {
    heap: Vec<u64>,
    stack: [u64; STACK_LEN],
    acc: f64,
}

impl ComputeState {
    fn new() -> Self {
        let mut heap = Vec::with_capacity(HEAP_LEN);
        for i in 0..HEAP_LEN {
            heap.push((i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03);
        }
        let mut stack = [0u64; STACK_LEN];
        for (i, slot) in stack.iter_mut().enumerate() {
            *slot = (i as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ 0x94D0_49BB_1331_11EB;
        }
        Self { heap, stack, acc: 0.0 }
    }

    fn step(&mut self, tick: u64) {
        for k in 0..16usize {
            let idx = ((tick as usize).wrapping_mul(131) + k * 977) % HEAP_LEN;
            let mixed = self.heap[idx]
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(tick.wrapping_add((k as u64) << 8));
            self.heap[idx] = mixed.rotate_left(7);
        }
        for (k, slot) in self.stack.iter_mut().enumerate() {
            let mixed = slot
                .wrapping_mul(2_862_933_555_777_941_757)
                .wrapping_add((tick << 32) ^ (k as u64));
            let shift = ((tick as usize + k) % 63 + 1) as u32;
            *slot = mixed.rotate_left(shift);
        }
        self.acc = self.acc * 1.0001 + (tick as f64) * 0.25;
    }

    fn hash(&self) -> u64 {
        let mut hash = FNV_OFFSET;
        for &value in &self.heap {
            fnv_u64(&mut hash, value);
        }
        for &value in &self.stack {
            fnv_u64(&mut hash, value);
        }
        fnv_u64(&mut hash, self.acc.to_bits());
        hash
    }
}

fn reference_compute(ticks: u64) -> u64 {
    let mut heap = vec![0u64; HEAP_LEN];
    for (i, slot) in heap.iter_mut().enumerate() {
        *slot = (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03;
    }
    let mut stack = [0u64; STACK_LEN];
    for (i, slot) in stack.iter_mut().enumerate() {
        *slot = (i as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ 0x94D0_49BB_1331_11EB;
    }
    let mut acc = 0.0f64;
    let mut tick = 1u64;
    while tick <= ticks {
        for k in 0..16usize {
            let idx = ((tick as usize).wrapping_mul(131) + k * 977) % HEAP_LEN;
            let mixed = heap[idx]
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(tick.wrapping_add((k as u64) << 8));
            heap[idx] = mixed.rotate_left(7);
        }
        for (k, slot) in stack.iter_mut().enumerate() {
            let mixed = slot
                .wrapping_mul(2_862_933_555_777_941_757)
                .wrapping_add((tick << 32) ^ (k as u64));
            let shift = ((tick as usize + k) % 63 + 1) as u32;
            *slot = mixed.rotate_left(shift);
        }
        acc = acc * 1.0001 + (tick as f64) * 0.25;
        tick += 1;
    }
    let mut hash = FNV_OFFSET;
    for &value in &heap {
        fnv_u64(&mut hash, value);
    }
    for &value in &stack {
        fnv_u64(&mut hash, value);
    }
    fnv_u64(&mut hash, acc.to_bits());
    hash
}

fn write_flush(writer: &mut impl Write, bytes: &[u8], label: &str) -> Result<(), String> {
    writer
        .write_all(bytes)
        .and_then(|()| writer.flush())
        .map_err(|error| format!("{label}: {error}"))
}

fn emit(sink: &mut impl Write, file: &mut Option<File>, line: &str) -> Result<(), String> {
    write_flush(sink, line.as_bytes(), "stdout")?;
    if let Some(file) = file.as_mut() {
        write_flush(file, line.as_bytes(), "out file")?;
    }
    Ok(())
}

fn run_compute(
    ticks: u64,
    delay_ms: u64,
    out_path: Option<&Path>,
    sink: &mut impl Write,
) -> Result<(), String> {
    let mut out_file = match out_path {
        Some(path) => Some(
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .map_err(|error| format!("{}: {error}", path.display()))?,
        ),
        None => None,
    };
    let mut state = ComputeState::new();
    for tick in 1..=ticks {
        state.step(tick);
        let hash = state.hash();
        let line = format!("TICK {tick} HASH {hash:016x}\n");
        emit(sink, &mut out_file, &line)?;
        thread::sleep(Duration::from_millis(delay_ms));
    }
    let final_hash = state.hash();
    let reference = reference_compute(ticks);
    if final_hash == reference && state.acc.is_finite() {
        let line = format!("MIGWORK-COMPUTE-PASS final_hash={final_hash:016x}\n");
        emit(sink, &mut out_file, &line)?;
        Ok(())
    } else {
        emit(sink, &mut out_file, "MIGWORK-COMPUTE-FAIL\n")?;
        Err("compute verification failed".to_string())
    }
}

thread_local! {
    static TLS_ID: Cell<u64> = const { Cell::new(0) };
}

type SharedCounter = Arc<(AtomicU64, Mutex<Vec<(u64, u64)>>)>;

fn thread_worker(id: u64, ticks: u64, delay_ms: u64, shared: SharedCounter) {
    TLS_ID.with(|cell| cell.set(id));
    let mut previous = Instant::now();
    for tick in 1..=ticks {
        TLS_ID.with(|cell| assert_eq!(cell.get(), id, "thread-local id drifted"));
        let now = Instant::now();
        assert!(now >= previous, "Instant went backwards for thread {id}");
        previous = now;
        let (counter, log) = &*shared;
        counter.fetch_add(1, Ordering::SeqCst);
        log.lock().expect("thread log").push((id, tick));
        thread::sleep(Duration::from_millis(delay_ms));
    }
}

fn run_threads(ticks: u64, delay_ms: u64, sink: &mut impl Write) -> Result<(), String> {
    TLS_ID.with(|cell| cell.set(100));
    let shared: SharedCounter = Arc::new((AtomicU64::new(0), Mutex::new(Vec::new())));
    let mut workers = Vec::new();
    for id in [201u64, 202u64] {
        let shared = Arc::clone(&shared);
        workers.push(thread::spawn(move || thread_worker(id, ticks, delay_ms, shared)));
    }
    let mut previous = Instant::now();
    for tick in 1..=ticks {
        TLS_ID.with(|cell| assert_eq!(cell.get(), 100, "main thread-local id drifted"));
        let now = Instant::now();
        assert!(now >= previous, "Instant went backwards for main thread");
        previous = now;
        let (counter, log) = &*shared;
        counter.fetch_add(1, Ordering::SeqCst);
        log.lock().expect("thread log").push((100, tick));
        let sum = counter.load(Ordering::SeqCst);
        let line = format!("THREADS-TICK {tick} sum={sum}\n");
        emit(sink, &mut None, &line)?;
        thread::sleep(Duration::from_millis(delay_ms));
    }
    for worker in workers {
        worker.join().map_err(|_| "worker thread panicked".to_string())?;
    }
    let (counter, log) = &*shared;
    assert_eq!(counter.load(Ordering::SeqCst), 3 * ticks, "increment count");
    let log = log.lock().expect("thread log");
    assert_eq!(log.len() as u64, 3 * ticks, "entry count");
    for tick in 1..=ticks {
        for id in [100u64, 201, 202] {
            assert!(
                log.iter().any(|&(thread_id, entry_tick)| thread_id == id && entry_tick == tick),
                "missing entry for thread {id} tick {tick}"
            );
        }
    }
    emit(sink, &mut None, "MIGWORK-THREADS-PASS\n")?;
    Ok(())
}

fn fixture() -> [u8; 128] {
    let mut bytes = [0u8; 128];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = (i as u8).wrapping_mul(37).wrapping_add(11);
    }
    bytes
}

fn run_nsfd(
    ticks: u64,
    delay_ms: u64,
    work_dir: &Path,
    sink: &mut impl Write,
) -> Result<(), String> {
    std::env::set_var("MIG_TEST", "hello_r9");
    let sub = work_dir.join("sub");
    std::fs::create_dir_all(&sub).map_err(|error| format!("{}: {error}", sub.display()))?;
    let fixture = fixture();
    let seek_path = sub.join("seek.dat");
    std::fs::write(&seek_path, &fixture)
        .map_err(|error| format!("{}: {error}", seek_path.display()))?;
    let mut seek_file = OpenOptions::new()
        .read(true)
        .open(&seek_path)
        .map_err(|error| format!("{}: {error}", seek_path.display()))?;
    let mut prefix = [0u8; 32];
    seek_file
        .read_exact(&mut prefix)
        .map_err(|error| format!("{}: {error}", seek_path.display()))?;
    assert_eq!(prefix, fixture[..32], "seek fixture prefix");
    std::env::set_current_dir(&sub).map_err(|error| format!("{}: {error}", sub.display()))?;

    // One pipe syscall yields the paired #|/data and #|/data1 ends;
    // opening those paths separately attaches two unrelated pipes.
    let (mut pipe_reader, mut pipe_writer) =
        std::io::pipe().map_err(|error| format!("pipe: {error}"))?;
    let pre_payload = b"PIPE-PRE-MIG-PAYLOAD-0123456789";
    pipe_writer
        .write_all(pre_payload)
        .and_then(|()| pipe_writer.flush())
        .map_err(|error| format!("pipe write: {error}"))?;

    let ready = format!("NSFD-READY pid={}\n", std::process::id());
    emit(sink, &mut None, &ready)?;
    for tick in 1..=ticks {
        let line = format!("NSFD-TICK {tick}\n");
        emit(sink, &mut None, &line)?;
        thread::sleep(Duration::from_millis(delay_ms));
    }

    assert_eq!(
        std::env::var("MIG_TEST").as_deref(),
        Ok("hello_r9"),
        "MIG_TEST after migration"
    );
    let cwd = std::env::current_dir().map_err(|error| format!("current_dir: {error}"))?;
    assert!(cwd.ends_with("sub"), "cwd does not end with sub: {}", cwd.display());
    let mut next = [0u8; 32];
    seek_file
        .read_exact(&mut next)
        .map_err(|error| format!("seek.dat: {error}"))?;
    assert_eq!(next, fixture[32..64], "seeked read after migration");
    let mut got_pre = vec![0u8; pre_payload.len()];
    pipe_reader
        .read_exact(&mut got_pre)
        .map_err(|error| format!("pipe pre read: {error}"))?;
    assert_eq!(got_pre.as_slice(), pre_payload.as_slice(), "buffered pipe payload");
    let post_payload = b"PIPE-POST-MIG";
    pipe_writer
        .write_all(post_payload)
        .and_then(|()| pipe_writer.flush())
        .map_err(|error| format!("pipe post write: {error}"))?;
    let mut got_post = [0u8; 13];
    pipe_reader
        .read_exact(&mut got_post[..post_payload.len()])
        .map_err(|error| format!("pipe post read: {error}"))?;
    assert_eq!(&got_post[..post_payload.len()], post_payload, "round-trip pipe payload");
    emit(sink, &mut None, "MIGWORK-NSFD-PASS\n")?;
    Ok(())
}

fn parse_u64(value: &str, flag: &str) -> Result<u64, String> {
    value.parse::<u64>().map_err(|_| format!("invalid value for {flag}: {value}"))
}

fn run_certified(control: &str, mode: &str, sink: &mut impl Write) -> Result<(), String> {
    let mut stream = TcpStream::connect(control).map_err(|e| format!("connect {control}: {e}"))?;
    let timeout = Some(Duration::from_secs(60));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    let command = match mode {
        "source" => "WORKLOAD-SOURCE",
        "dest" => "WORKLOAD-DEST",
        "old-write" => "OLD-WRITE-REFUSED",
        "retry" => "RETRY-CHECK",
        other => return Err(format!("certified mode: unknown {other}")),
    };
    stream
        .write_all(command.as_bytes())
        .and_then(|()| stream.write_all(b"\n"))
        .and_then(|()| stream.flush())
        .map_err(|e| format!("control write: {e}"))?;
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply).map_err(|e| format!("control read: {e}"))?;
    let reply = reply.trim();
    if let Some(body) = reply.strip_prefix("OK") {
        let line = format!("{}
", body.trim());
        write_flush(sink, line.as_bytes(), "stdout")?;
        Ok(())
    } else if let Some(err) = reply.strip_prefix("ERR") {
        Err(err.trim().to_string())
    } else {
        Err(format!("malformed certified control reply: {reply:?}"))
    }
}

fn usage() -> String {
    "usage: migwork <compute|threads|nsfd|certified> [--ticks N] [--delay-ms MS] [--out PATH] [--work-dir DIR] [--control HOST:PORT] [--mode source|dest|old-write|retry]"
        .to_string()
}

fn real_main(args: &[String]) -> Result<(), String> {
    let Some((mode, rest)) = args.split_first() else {
        return Err(usage());
    };
    let mut ticks = match mode.as_str() {
        "compute" => 40,
        "threads" | "nsfd" => 30,
        "certified" => 0,
        other => return Err(format!("unknown mode: {other}\n{}", usage())),
    };
    let mut delay_ms = 150u64;
    let mut out: Option<PathBuf> = None;
    let mut work_dir = PathBuf::from("/tmp/migwork-ns");
    let mut control: Option<String> = None;
    let mut cert_mode = "source".to_string();
    let mut index = 0usize;
    while index < rest.len() {
        let flag = rest[index].as_str();
        index += 1;
        let value = rest.get(index).ok_or_else(|| format!("{flag} needs a value"))?;
        index += 1;
        match flag {
            "--ticks" => ticks = parse_u64(value, flag)?,
            "--delay-ms" => delay_ms = parse_u64(value, flag)?,
            "--out" if mode == "compute" => out = Some(PathBuf::from(value)),
            "--work-dir" if mode == "nsfd" => work_dir = PathBuf::from(value),
            "--control" if mode == "certified" => control = Some(value.to_string()),
            "--mode" if mode == "certified" => cert_mode = value.to_string(),
            _ => return Err(format!("unknown argument for {mode}: {flag}")),
        }
    }
    let stdout = std::io::stdout();
    let mut sink = stdout.lock();
    match mode.as_str() {
        "compute" => run_compute(ticks, delay_ms, out.as_deref(), &mut sink),
        "threads" => run_threads(ticks, delay_ms, &mut sink),
        "nsfd" => run_nsfd(ticks, delay_ms, &work_dir, &mut sink),
        "certified" => {
            let control = control.ok_or("certified mode needs --control HOST:PORT")?;
            run_certified(&control, &cert_mode, &mut sink)
        }
        _ => unreachable!(),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match real_main(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, PoisonError};

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn compute_mode_finishes_cleanly() {
        let _guard = lock();
        let mut out = Vec::new();
        run_compute(3, 5, None, &mut out).expect("compute mode");
        let text = String::from_utf8(out).expect("utf8");
        assert_eq!(text.lines().filter(|line| line.starts_with("TICK ")).count(), 3);
        let last = text.lines().last().unwrap_or("");
        assert!(last.starts_with("MIGWORK-COMPUTE-PASS final_hash="), "last line: {last}");
        assert_eq!(last.len(), "MIGWORK-COMPUTE-PASS final_hash=".len() + 16);

        let path = std::env::temp_dir().join(format!("migwork-compute-test-{}.log", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut teed = Vec::new();
        run_compute(3, 5, Some(&path), &mut teed).expect("compute mode with out");
        let file_text = std::fs::read_to_string(&path).expect("out file");
        assert_eq!(file_text.as_bytes(), teed.as_slice());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn threads_mode_finishes_cleanly() {
        let _guard = lock();
        let mut out = Vec::new();
        run_threads(3, 5, &mut out).expect("threads mode");
        let text = String::from_utf8(out).expect("utf8");
        assert_eq!(text.lines().filter(|line| line.starts_with("THREADS-TICK ")).count(), 3);
        assert!(text.ends_with("MIGWORK-THREADS-PASS\n"), "output: {text}");
    }

    #[test]
    fn nsfd_mode_finishes_cleanly() {
        let _guard = lock();
        let original = std::env::current_dir().expect("cwd");
        let work = std::env::temp_dir().join(format!("migwork-ns-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        let mut out = Vec::new();
        let result = run_nsfd(3, 5, &work, &mut out);
        let _ = std::env::set_current_dir(&original);
        let _ = std::fs::remove_dir_all(&work);
        result.expect("nsfd mode");
        let text = String::from_utf8(out).expect("utf8");
        assert!(text.contains("NSFD-READY pid="), "output: {text}");
        assert_eq!(text.lines().filter(|line| line.starts_with("NSFD-TICK ")).count(), 3);
        assert!(text.ends_with("MIGWORK-NSFD-PASS\n"), "output: {text}");
    }
}
