//! `audiomux` — the synchronized network audio multiplexer.
//!
//! `serve` posts the synthetic `/dev/audio*` namespace as a 9P2000 server
//! on the standard streams; `sim` runs the PI loop against deterministic
//! endpoints; `stat` reads one binary `/dev/audiostat`; `play` fans raw
//! PCM from standard input to mounted `<node>/audio` files.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Read, Write};

use audiomux::ring::PcmFormat;
use audiomux::stat::AudioStatRecord;
use audiomux::sync::{AudioSink, DEFAULT_SAFETY_NS, SimSink, SyncSession};
use audiomux::vfs::AudioVfs;

fn usage() {
    eprintln!(
        "usage:
  audiomux serve [speed=48000] [channels=2] [bits=16] [sink=name:rtt_ms:drift_ppb[:hw_ms]]...
  audiomux sim   [seconds=60] [tick_ms=10] [sink=name:rtt_ms:drift_ppb[:hw_ms]]...
  audiomux stat  path=<file>|/dev/audiostat
  audiomux play  <node-dir>... < input.raw"
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]),
        Some("sim") => sim(&args[1..]),
        Some("stat") => stat(&args[1..]),
        Some("play") => play(&args[1..]),
        _ => {
            usage();
            return;
        }
    };
    if let Err(error) = outcome {
        eprintln!("audiomux: {error}");
        std::process::exit(1);
    }
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().find_map(|argument| argument.strip_prefix(&format!("{name}=")))
}

fn parse_u64(value: &str, what: &str) -> Result<u64, String> {
    value.parse().map_err(|_| format!("{what}: not a number: {value}"))
}

fn parse_i32(value: &str, what: &str) -> Result<i32, String> {
    value.trim_start_matches('+').parse().map_err(|_| format!("{what}: not a number: {value}"))
}

fn format_from(args: &[String]) -> Result<PcmFormat, String> {
    let rate = match arg(args, "speed") {
        Some(value) => parse_u64(value, "speed")? as u32,
        None => 48_000,
    };
    let channels = match arg(args, "channels") {
        Some(value) => parse_u64(value, "channels")? as u8,
        None => 2,
    };
    let bits = match arg(args, "bits") {
        Some(value) => parse_u64(value, "bits")? as u8,
        None => 16,
    };
    PcmFormat::new(rate, channels, bits).map_err(|error| error.to_string())
}

fn sink_from(spec: &str, format: PcmFormat) -> Result<Box<dyn AudioSink>, String> {
    let mut parts = spec.split(':');
    let name = parts.next().filter(|name| !name.is_empty()).unwrap_or("sink");
    let rtt_ms = parse_u64(parts.next().unwrap_or("0"), "rtt_ms")?;
    let drift_ppb = parse_i32(parts.next().unwrap_or("0"), "drift_ppb")?;
    let hw_delay_ms = parse_u64(parts.next().unwrap_or("0"), "hw_delay_ms")?;
    let capacity = (format.sample_rate as usize / 5).max(1024);
    let sink = SimSink::new(
        name,
        format,
        capacity,
        rtt_ms * 1_000_000,
        drift_ppb,
        hw_delay_ms * 1_000_000,
    )
    .map_err(|error| error.to_string())?;
    Ok(Box::new(sink))
}

fn sinks_from(args: &[String], format: PcmFormat) -> Result<Vec<Box<dyn AudioSink>>, String> {
    let mut sinks = Vec::new();
    for argument in args {
        if let Some(spec) = argument.strip_prefix("sink=") {
            sinks.push(sink_from(spec, format)?);
        }
    }
    if sinks.is_empty() {
        sinks.push(sink_from("local:0:0", format)?);
    }
    Ok(sinks)
}

/// The standard streams as one 9P connection.
struct Stdio {
    input: io::Stdin,
    output: io::Stdout,
}

impl Read for Stdio {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Write for Stdio {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.output.flush()
    }
}

fn serve(args: &[String]) -> Result<(), String> {
    let format = format_from(args)?;
    let sinks = sinks_from(args, format)?;
    let mut vfs = AudioVfs::with_sinks(format, sinks)?;
    let mut connection = Stdio { input: io::stdin(), output: io::stdout() };
    r9_9p::serve(&mut connection, &mut vfs).map_err(|error| format!("serve: {error}"))
}

fn sine_block(format: PcmFormat, frames: usize, phase: &mut f64) -> Vec<u8> {
    let bytes_per_sample = format.bytes_per_sample();
    let mut block = vec![0u8; frames * format.frame_bytes()];
    let step = 2.0 * std::f64::consts::PI * 440.0 / format.sample_rate as f64;
    for frame in 0..frames {
        let sample = (phase.sin() * 0.25 * 8_388_607.0) as i32;
        for channel in 0..format.channels as usize {
            let at = frame * format.frame_bytes() + channel * bytes_per_sample;
            audiomux::ring::encode_sample(format, sample, &mut block[at..at + bytes_per_sample]);
        }
        *phase = (*phase + step) % (2.0 * std::f64::consts::PI);
    }
    block
}

fn sim(args: &[String]) -> Result<(), String> {
    let format = format_from(args)?;
    let seconds = match arg(args, "seconds") {
        Some(value) => parse_u64(value, "seconds")?,
        None => 60,
    };
    let tick_ms = match arg(args, "tick_ms") {
        Some(value) => parse_u64(value, "tick_ms")?,
        None => 10,
    };
    if tick_ms == 0 {
        return Err("tick_ms must be nonzero".into());
    }
    let sinks = sinks_from(args, format)?;
    let mut session = SyncSession::new(format, sinks, DEFAULT_SAFETY_NS)?;
    let tick_ns = tick_ms * 1_000_000;
    let frames = (format.sample_rate as u64 * tick_ns / 1_000_000_000) as usize;
    let ticks = seconds * 1_000 / tick_ms;
    let settle_ticks = (2_000 / tick_ms).min(ticks);
    let mut phase: f64 = 0.0;
    for tick in 0..ticks {
        if tick == settle_ticks {
            session.reset_peak();
        }
        let block = sine_block(format, frames, &mut phase);
        session.push_source(&block);
        session.tick(tick_ns);
    }
    println!(
        "audiomux: {} endpoints, {} s at {} ms epochs, horizon {} ms",
        session.names().len(),
        seconds,
        tick_ms,
        session.horizon_ns() / 1_000_000
    );
    for name in session.names() {
        let stat = session.stat_of(name).unwrap_or_default();
        let lead = session.lead_of(name).map(|lead| lead.lead_ns / 1_000_000).unwrap_or(0);
        let error = session.phase_error_ns(name).unwrap_or(0);
        let peak = session.max_phase_error_ns(name).unwrap_or(0);
        let jitter = session.jitter_underruns(name).unwrap_or(0);
        println!(
            "audiomux: {name} drift={:+}ppb lead={lead}ms error={:.3}ms peak={:.3}ms \
             dma_underruns={} jitter_underruns={}",
            stat.clock_drift_ppb,
            error as f64 / 1_000_000.0,
            peak as f64 / 1_000_000.0,
            stat.cumulative_underruns,
            jitter
        );
    }
    Ok(())
}

fn stat(args: &[String]) -> Result<(), String> {
    let path =
        arg(args, "path").or_else(|| args.first().map(String::as_str)).ok_or("stat: no path")?;
    let bytes = fs::read(path).map_err(|error| format!("{path}: {error}"))?;
    match AudioStatRecord::from_slice(&bytes) {
        Ok(record) => {
            print!("{}", record.format_text());
            Ok(())
        }
        Err(_) => {
            print!("{}", String::from_utf8_lossy(&bytes));
            Ok(())
        }
    }
}

fn play(args: &[String]) -> Result<(), String> {
    let mut nodes = Vec::new();
    for argument in args {
        if let Some(path) = argument.strip_prefix("node=") {
            nodes.push(path.to_string());
        } else if !argument.starts_with("sink=") {
            nodes.push(argument.clone());
        }
    }
    if nodes.is_empty() {
        return Err("play needs at least one node directory".into());
    }
    let mut files = Vec::new();
    for node in &nodes {
        let path = format!("{node}/audio");
        let file = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|error| format!("{path}: {error}"))?;
        files.push(file);
    }
    let mut input = io::stdin().lock();
    let mut block = [0u8; 4096];
    loop {
        let read = input.read(&mut block).map_err(|error| format!("read: {error}"))?;
        if read == 0 {
            break;
        }
        for file in &mut files {
            file.write_all(&block[..read]).map_err(|error| format!("write: {error}"))?;
        }
    }
    for file in &mut files {
        file.flush().map_err(|error| format!("flush: {error}"))?;
    }
    Ok(())
}
