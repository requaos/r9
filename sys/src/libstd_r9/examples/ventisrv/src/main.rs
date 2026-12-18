//! `ventisrv` — serve a Venti store on a TCP address or the standard
//! streams.
//!
//! ```text
//! ventisrv --dev <path> (--listen <addr> | --stdio)
//!          [--index <path>] [--format] [--stats]
//! ```
//!
//! `--dev` names the block device: a regular file on the host, or `#S`'s
//! data file on r9.  `--index` names an `R9VIDX01` disk index device, so
//! the store's score index lives on disk with a bounded hot RAM cache.
//! `--format` writes a fresh Venti header before the store is opened (and a
//! fresh index header when `--index` is given).  `--stats` prints the
//! store's sizing report and the server's counters to standard error; the
//! protocol's bytes are never mixed with diagnostics, so `--stdio` is safe.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::net::TcpListener;

use venti::compress::ZstdCodec;
use venti::disk_index::{DiskIndex, format_index};
use venti::format;

use ventisrv::filedev::FileBlockDev;
use ventisrv::server::{DEFAULT_INDEX_BUDGET, DEFAULT_BUDGET, Stats, VentiServer};

fn usage() -> ! {
    eprintln!(
        "usage: ventisrv --dev <path> (--listen <host:port> | --stdio) [--index <path>] [--format] [--stats]"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args) {
        eprintln!("ventisrv: {error}");
        usage();
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let mut dev_path = None;
    let mut index_path = None;
    let mut listen = None;
    let mut stdio = false;
    let mut do_format = false;
    let mut show_stats = false;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--dev" => {
                index += 1;
                dev_path = Some(args.get(index).ok_or("--dev needs a path")?.clone());
            }
            "--index" => {
                index += 1;
                index_path = Some(args.get(index).ok_or("--index needs a path")?.clone());
            }
            "--listen" => {
                index += 1;
                listen = Some(args.get(index).ok_or("--listen needs an address")?.clone());
            }
            "--stdio" => stdio = true,
            "--format" => do_format = true,
            "--stats" => show_stats = true,
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    let dev_path = dev_path.ok_or("missing --dev")?;
    if stdio == listen.is_some() {
        return Err("name exactly one of --listen and --stdio".to_string());
    }

    let mut dev = FileBlockDev::open(&dev_path).map_err(|error| format!("{dev_path}: {error}"))?;
    let geometry = if do_format {
        let geometry =
            format::format(&mut dev).map_err(|error| format!("format {dev_path}: {error:?}"))?;
        eprintln!("ventisrv: formatted {dev_path}: {} blocks of 64 KiB", geometry.block_count);
        Some(geometry)
    } else {
        None
    };
    let (mut server, report, disk_plan) = if let Some(index_path) = &index_path {
        let mut index_dev =
            FileBlockDev::open(index_path).map_err(|error| format!("{index_path}: {error}"))?;
        if let Some(geometry) = geometry {
            format_index(&mut index_dev, geometry.block_count)
                .map_err(|error| format!("format index {index_path}: {error:?}"))?;
            eprintln!(
                "ventisrv: formatted index {index_path}: {} store blocks",
                geometry.block_count
            );
        }
        let disk_index = DiskIndex::open(index_dev, DEFAULT_INDEX_BUDGET)
            .map_err(|error| format!("open index {index_path}: {error:?}"))?;
        let disk_plan = disk_index.plan();
        let (server, report) = VentiServer::open_with_disk_index(dev, disk_index, DEFAULT_BUDGET)
            .map_err(|error| format!("open {dev_path}: {error:?}"))?;
        (server, report, Some(disk_plan))
    } else {
        let (server, report) = VentiServer::open(dev, DEFAULT_BUDGET)
            .map_err(|error| format!("open {dev_path}: {error:?}"))?;
        (server, report, None)
    };
    server.set_compressor(Box::new(ZstdCodec));
    eprintln!(
        "ventisrv: store {} bytes, {} blocks, next block {}",
        report.sizing.store_bytes, report.store_blocks, report.next_block
    );
    if let Some(disk_plan) = disk_plan {
        for line in report.sizing.mount_report_with_disk_index(&disk_plan).lines() {
            eprintln!("{line}");
        }
    } else if show_stats {
        for line in report.sizing.mount_report().lines() {
            eprintln!("{line}");
        }
    }

    if stdio {
        let mut conn = Stdio::default();
        let stats = server.serve(&mut conn).map_err(|error| format!("stdio: {error}"))?;
        report_stats(show_stats, stats);
        return Ok(());
    }

    let addr = listen.ok_or("missing --listen")?;
    let listener = TcpListener::bind(&addr).map_err(|error| format!("bind {addr}: {error}"))?;
    eprintln!("ventisrv: serving Venti on {addr}");
    for incoming in listener.incoming() {
        match incoming {
            Ok(mut conn) => match server.serve(&mut conn) {
                Ok(stats) => report_stats(show_stats, stats),
                Err(error) => eprintln!("ventisrv: connection: {error}"),
            },
            Err(error) => eprintln!("ventisrv: accept: {error}"),
        }
    }
    Ok(())
}

fn report_stats(show: bool, stats: Stats) {
    if show {
        eprintln!(
            "ventisrv: hellos {} reads {} writes {} (dedup {}) syncs {} errors {}",
            stats.hellos, stats.reads, stats.writes, stats.dedup_writes, stats.syncs, stats.errors
        );
    }
}

/// The standard streams as one `Read + Write` connection.
struct Stdio {
    input: io::Stdin,
    output: io::Stdout,
}

impl Default for Stdio {
    fn default() -> Stdio {
        Stdio { input: io::stdin(), output: io::stdout() }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arguments_name_one_transport_and_a_device() {
        let args = |parts: &[&str]| parts.iter().map(|part| part.to_string()).collect::<Vec<_>>();
        assert!(run(&args(&["--dev", "/tmp/nope"])).is_err());
        assert!(run(&args(&["--stdio"])).is_err());
        assert!(run(&args(&["--dev", "/tmp/nope", "--stdio", "--listen", "x:1"])).is_err());
        assert!(run(&args(&["--dev", "/tmp/nope", "--bogus"])).is_err());
    }
}
