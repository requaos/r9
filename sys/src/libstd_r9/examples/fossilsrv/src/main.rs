//! `fossilsrv` — serve a Fossil filesystem over 9P2000.
//!
//! ```text
//! fossilsrv --dev <path> (--listen <addr> | --stdio | --post-srv <name>)
//!           [--rbac <policy>] [--rbac-key <hex|path>] [--ctl <path>]
//!           [--format] [--stats] [--budget <MiB>]
//! ```
//!
//! `--dev` is a regular file on the host or `#S`'s data file on r9.
//! `--format` writes a fresh Venti image and an empty Fossil root.
//! `--rbac` attaches a signed `R9RBAC01` policy whose trust key comes from
//! `--rbac-key` or the sidecar `<policy>.pub`.  `--ctl` names the synthetic
//! control file (default `/adm/ctl`); `snap`/`gc`/`rbac-reload`/`stats`
//! are written to it and its read returns the last output.  `--post-srv`
//! posts the server's end of a pipe as `/srv/<name>` through
//! `std::os::r9::post_service` on r9 targets.

#![forbid(unsafe_code)]
// r9's target spec names its OS `r9`; the host rustc's list does not.
#![allow(unexpected_cfgs)]

use std::io::{self, Read, Write};
use std::net::TcpListener;

use fossil::fs::FsOptions;
use fossil::rbac::RbacEnforcer;

use fossilsrv::handler::{DEFAULT_CTL, FossilHandler, Stats};
use fossilsrv::policy;
use fossilsrv::{FileFs, filedev::FileBlockDev};

/// The store's memory budget by default: 64 MiB.
const DEFAULT_BUDGET: u64 = 64 * 1024 * 1024;
/// The block cache's capacity by default: 4 MiB.
const DEFAULT_CACHE: usize = 4 * 1024 * 1024;

fn usage() -> ! {
    eprintln!(
        "usage: fossilsrv --dev <path> (--listen <host:port> | --stdio | --post-srv <name>)\n\
         \x20           [--rbac <policy>] [--rbac-key <hex|path>] [--ctl <path>]\n\
         \x20           [--format] [--stats] [--budget <MiB>]"
    );
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Err(error) = run(&args) {
        eprintln!("fossilsrv: {error}");
        usage();
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let mut dev_path = None;
    let mut listen = None;
    let mut stdio = false;
    let mut post_srv = None;
    let mut rbac = None;
    let mut rbac_key = None;
    let mut ctl = DEFAULT_CTL.to_vec();
    let mut do_format = false;
    let mut show_stats = false;
    let mut budget = DEFAULT_BUDGET;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--dev" => {
                index += 1;
                dev_path = Some(args.get(index).ok_or("--dev needs a path")?.clone());
            }
            "--listen" => {
                index += 1;
                listen = Some(args.get(index).ok_or("--listen needs an address")?.clone());
            }
            "--stdio" => stdio = true,
            "--post-srv" => {
                index += 1;
                post_srv = Some(args.get(index).ok_or("--post-srv needs a name")?.clone());
            }
            "--rbac" => {
                index += 1;
                rbac = Some(args.get(index).ok_or("--rbac needs a path")?.clone());
            }
            "--rbac-key" => {
                index += 1;
                let value = args.get(index).ok_or("--rbac-key needs a key")?;
                rbac_key = Some(policy::trust_key_argument(value)?);
            }
            "--ctl" => {
                index += 1;
                ctl = args.get(index).ok_or("--ctl needs a path")?.as_bytes().to_vec();
            }
            "--format" => do_format = true,
            "--stats" => show_stats = true,
            "--budget" => {
                index += 1;
                let mib: u64 = args
                    .get(index)
                    .ok_or("--budget needs MiB")?
                    .parse()
                    .map_err(|_| "bad budget")?;
                budget = mib.checked_mul(1024 * 1024).ok_or("budget is too large")?;
                if budget < 32 * 1024 * 1024 {
                    return Err("budget must be at least 32 MiB".to_string());
                }
            }
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    let dev_path = dev_path.ok_or("missing --dev")?;
    if ctl.is_empty() || ctl == b"/" {
        return Err("--ctl must name a file, not the root".to_string());
    }
    let transports = (stdio as usize) + (listen.is_some() as usize) + (post_srv.is_some() as usize);
    if transports != 1 {
        return Err("name exactly one of --listen, --stdio and --post-srv".to_string());
    }

    let dev = FileBlockDev::open(&dev_path).map_err(|error| format!("{dev_path}: {error}"))?;
    let options = FsOptions::new(budget, DEFAULT_CACHE);
    let mut fs = if do_format {
        FileFs::format(dev, options).map_err(|error| format!("format {dev_path}: {error}"))?
    } else {
        FileFs::open(dev, options).map_err(|error| format!("open {dev_path}: {error}"))?
    };
    if let Some(path) = &rbac {
        let policy = policy::load_policy(path, rbac_key)?;
        let seq = policy.header.policy_seq;
        fs.attach_rbac_enforcer(RbacEnforcer::new(policy));
        eprintln!("fossilsrv: attached RBAC policy {path} at sequence {seq}");
    }
    eprintln!(
        "fossilsrv: root {} ({} snapshots)",
        hex(&fs.root()),
        fs.snapshots().map(|rows| rows.len()).unwrap_or(0)
    );
    if show_stats {
        eprintln!("fossilsrv: ctl {}", String::from_utf8_lossy(&ctl));
    }

    if stdio {
        let mut conn = Stdio::default();
        let (_, outcome) = converse(fs, options, ctl, rbac_key, &mut conn);
        let stats = outcome.map_err(|error| format!("stdio: {error}"))?;
        report_stats(show_stats, stats);
        return Ok(());
    }

    if let Some(name) = post_srv {
        return post_and_serve(&name, fs, options, ctl, rbac_key, show_stats);
    }

    let addr = listen.ok_or("missing --listen")?;
    let listener = TcpListener::bind(&addr).map_err(|error| format!("bind {addr}: {error}"))?;
    eprintln!("fossilsrv: serving 9P on {addr}");
    for incoming in listener.incoming() {
        match incoming {
            Ok(mut conn) => {
                let (back, outcome) = converse(fs, options, ctl.clone(), rbac_key, &mut conn);
                fs = match back {
                    Some(fs) => fs,
                    None => {
                        eprintln!("fossilsrv: the filesystem was lost by a failed GC reopen");
                        return Err("filesystem lost".to_string());
                    }
                };
                match outcome {
                    Ok(stats) => report_stats(show_stats, stats),
                    Err(error) => eprintln!("fossilsrv: connection: {error}"),
                }
            }
            Err(error) => eprintln!("fossilsrv: accept: {error}"),
        }
    }
    Ok(())
}

/// One conversation: the handler takes the filesystem and gives it back.
fn converse<S: Read + Write>(
    fs: FileFs,
    options: FsOptions,
    ctl: Vec<u8>,
    trust_key: Option<[u8; 32]>,
    conn: &mut S,
) -> (Option<FileFs>, std::result::Result<Stats, String>) {
    let mut handler = FossilHandler::new(fs, options, ctl, trust_key);
    let outcome = r9_9p::serve(conn, &mut handler);
    let stats = handler.stats();
    let fs = handler.into_fs();
    match outcome {
        Ok(()) => (fs, Ok(stats)),
        Err(error) => (fs, Err(error.to_string())),
    }
}

fn report_stats(show: bool, stats: Stats) {
    if show {
        eprintln!(
            "fossilsrv: attaches {} reads {} writes {} creates {} removes {} snaps {} gcs {} reloads {} denied {}",
            stats.attaches,
            stats.reads,
            stats.writes,
            stats.creates,
            stats.removes,
            stats.snaps,
            stats.gcs,
            stats.reloads,
            stats.denied
        );
    }
}

fn hex(score: &[u8; 32]) -> String {
    score.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The standard streams as one connection.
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

#[cfg(target_os = "r9")]
fn post_and_serve(
    name: &str,
    fs: FileFs,
    options: FsOptions,
    ctl: Vec<u8>,
    trust_key: Option<[u8; 32]>,
    show_stats: bool,
) -> Result<(), String> {
    use std::fs::File;
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::post_service;

    let (server_end, speaker) = io::pipe().map_err(|error| format!("pipe: {error}"))?;
    let mut conn = File::from(OwnedFd::from(server_end));
    let posting = post_service(name, speaker.as_fd())
        .map_err(|error| format!("post /srv/{name}: {error}"))?;
    eprintln!("fossilsrv: posted /srv/{name}");
    let (_, outcome) = converse(fs, options, ctl, trust_key, &mut conn);
    let stats = outcome.map_err(|error| format!("session: {error}"))?;
    report_stats(show_stats, stats);
    drop(posting);
    Ok(())
}

#[cfg(not(target_os = "r9"))]
fn post_and_serve(
    _name: &str,
    _fs: FileFs,
    _options: FsOptions,
    _ctl: Vec<u8>,
    _trust_key: Option<[u8; 32]>,
    _show_stats: bool,
) -> Result<(), String> {
    Err("--post-srv is an r9 target's /srv posting; this host has none".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn the_transport_is_named_once_and_the_budget_is_bounded() {
        assert!(run(&args(&["--stdio"])).is_err());
        assert!(run(&args(&["--dev", "/tmp/nope", "--stdio", "--listen", "x:1"])).is_err());
        assert!(run(&args(&["--dev", "/tmp/nope", "--stdio", "--post-srv", "x"])).is_err());
        assert!(run(&args(&["--dev", "/tmp/nope", "--stdio", "--budget", "15"])).is_err());
        assert!(run(&args(&["--dev", "/tmp/nope", "--bogus"])).is_err());
    }
}
