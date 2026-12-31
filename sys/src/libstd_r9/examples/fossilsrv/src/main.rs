//! `fossilsrv` — serve a Fossil filesystem over 9P2000.
//!
//! ```text
//! fossilsrv --dev <path> (--aead-listen <addr> --domain <dom> --aname <name> | --stdio | --post-srv <name>)
//!           [--index <path>] [--rbac <policy>] [--rbac-key <hex|path>] [--ctl <path>]
//!           [--expected-peer <32hex>]... [--format] [--stats] [--budget <MiB>]
//! ```
//!
//! `--dev` is a regular file on the host or `#S`'s data file on r9.
//! `--index` names an `R9VIDX01` disk index device; `--budget` bounds the
//! hot RAM index cache and the Fossil block cache together.
//! `--format` writes a fresh Venti image and an empty Fossil root.
//! `--rbac` attaches a signed `R9RBAC\0\0` policy whose trust key comes from
//! `--rbac-key` or the sidecar `<policy>.pub`.  `--ctl` names the synthetic
//! control file (default `/adm/ctl`); `snap`/`gc`/`rbac-reload`/`stats`
//! are written to it and its read returns the last output.  `--post-srv`
//! starts a detached server (this image again, through r9-9p's
//! postmount) that posts the client end of a pipe as `/srv/<name>` and
//! serves it; the caller returns once the posting is there.

#![forbid(unsafe_code)]
// r9's target spec names its OS `r9`; the host rustc's list does not.
#![allow(unexpected_cfgs)]

use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::sync::Arc;

use fossil::fs::FsOptions;
use fossil::rbac::RbacEnforcer;

use fossilsrv::aead::{self, AeadConfig};
use fossilsrv::handler::{DEFAULT_CTL, FossilHandler, Stats};
use fossilsrv::policy;
use fossilsrv::{FileFs, filedev::FileBlockDev};
use r9_9p::postmount::{self, Post, Posting};

/// The store's memory budget by default: 64 MiB.
const DEFAULT_BUDGET: u64 = 64 * 1024 * 1024;
/// The block cache's capacity by default: 4 MiB.
const DEFAULT_CACHE: usize = 4 * 1024 * 1024;

fn usage() -> ! {
    eprintln!(
        "usage: fossilsrv --dev <path> (--aead-listen <host:port> --domain <dom> --aname <name> | --stdio | --post-srv <name>)\n\
         \x20           [--index <path>] [--rbac <policy>] [--rbac-key <hex|path>] [--ctl <path>]\n\
         \x20           [--expected-peer <32hex>]... [--factotum-ctl <path>] [--format] [--stats] [--budget <MiB>]"
    );
    std::process::exit(2);
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let (child, args) = postmount::split_child(&argv);
    if let Err(error) = run(child, args) {
        eprintln!("fossilsrv: {error}");
        usage();
    }
}

fn run(child: Option<postmount::Child>, args: &[String]) -> Result<(), String> {
    let mut dev_path = None;
    let mut index_path = None;
    let mut listen = None;
    let mut aead_listen = None;
    let mut domain = None;
    let mut aname = None;
    let mut expected_peers = Vec::new();
    let mut factotum_ctl = None;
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
            "--index" => {
                index += 1;
                index_path = Some(args.get(index).ok_or("--index needs a path")?.clone());
            }
            "--listen" => {
                index += 1;
                listen = Some(args.get(index).ok_or("--listen needs an address")?.clone());
            }
            "--aead-listen" => {
                index += 1;
                aead_listen =
                    Some(args.get(index).ok_or("--aead-listen needs an address")?.clone());
            }
            "--domain" => {
                index += 1;
                domain = Some(args.get(index).ok_or("--domain needs a domain")?.clone());
            }
            "--aname" => {
                index += 1;
                aname = Some(args.get(index).ok_or("--aname needs a service name")?.clone());
            }
            "--expected-peer" => {
                index += 1;
                let value = args.get(index).ok_or("--expected-peer needs a node id")?;
                expected_peers.push(
                    meshsession::crl::hex16(value)
                        .ok_or_else(|| "node id must be 32 hex digits".to_string())?,
                );
            }
            "--factotum-ctl" => {
                index += 1;
                factotum_ctl =
                    Some(args.get(index).ok_or("--factotum-ctl needs a path")?.clone());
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
            }
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    let dev_path = dev_path.ok_or("missing --dev")?;
    if index_path.is_none() && budget < 32 * 1024 * 1024 {
        return Err("budget must be at least 32 MiB".to_string());
    }
    if index_path.is_some() && budget < 1024 * 1024 {
        return Err("budget must be at least 1 MiB".to_string());
    }
    if ctl.is_empty() || ctl == b"/" {
        return Err("--ctl must name a file, not the root".to_string());
    }
    if listen.is_some() {
        return Err(
            "cleartext --listen is disabled: use --aead-listen --domain <dom> --aname <name>"
                .to_string(),
        );
    }
    if aead_listen.is_some() {
        if domain.is_none() {
            return Err("--aead-listen requires --domain".to_string());
        }
        if aname.is_none() {
            return Err("--aead-listen requires --aname".to_string());
        }
        if expected_peers.len() > 255 {
            return Err("too many --expected-peer entries".to_string());
        }
    }
    let transports = (stdio as usize) + (aead_listen.is_some() as usize) + (post_srv.is_some() as usize);
    if transports != 1 {
        return Err(
            "name exactly one of --aead-listen, --stdio and --post-srv".to_string(),
        );
    }
    // As lib9p's postmountsrv: the caller starts the server, which opens
    // the device and posts, and returns once the posting is there.
    let child = match (&post_srv, child) {
        (Some(name), None) => return postmount::start(&post(name), &[], args),
        (_, child) => child,
    };

    let dev = FileBlockDev::open(&dev_path).map_err(|error| format!("{dev_path}: {error}"))?;
    let options = if index_path.is_some() {
        // Split the one RAM budget: the disk index's hot cache keeps at least
        // its floor and the Fossil block cache gets the rest up to its default.
        let min_index = (venti::disk_index::MIN_CACHE_ENTRIES as u64)
            * venti::disk_index::CACHE_ENTRY_BYTES;
        let max_block = budget.saturating_sub(min_index);
        let block_cache =
            usize::try_from((budget / 8).min(DEFAULT_CACHE as u64).min(max_block))
                .unwrap_or(DEFAULT_CACHE);
        FsOptions::new(budget - block_cache as u64, block_cache)
    } else {
        FsOptions::new(budget, DEFAULT_CACHE)
    };
    let mut fs = match index_path.as_deref() {
        Some(index_path) => {
            let index_dev = FileBlockDev::open(index_path)
                .map_err(|error| format!("{index_path}: {error}"))?;
            if do_format {
                FileFs::format_with_disk_index(dev, index_dev, options)
                    .map_err(|error| format!("format {dev_path}: {error}"))?
            } else {
                FileFs::open_with_disk_index(dev, index_dev, options)
                    .map_err(|error| format!("open {dev_path}: {error}"))?
            }
        }
        None => {
            if do_format {
                FileFs::format(dev, options).map_err(|error| format!("format {dev_path}: {error}"))?
            } else {
                FileFs::open(dev, options).map_err(|error| format!("open {dev_path}: {error}"))?
            }
        }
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
        let mut conn = postmount::Stdio::open().map_err(|error| format!("stdio: {error}"))?;
        let (_, outcome) = converse(fs, options, ctl, rbac_key, &mut conn);
        let stats = outcome.map_err(|error| format!("stdio: {error}"))?;
        report_stats(show_stats, stats);
        return Ok(());
    }

    if let Some(child) = child {
        let mut stats = None;
        postmount::serve_child(&child, |conn| {
            let (_, outcome) = converse(fs, options, ctl, rbac_key, conn);
            stats = Some(outcome.map_err(io::Error::other)?);
            Ok(())
        })?;
        stats.into_iter().for_each(|stats| report_stats(show_stats, stats));
        return Ok(());
    }

    let addr = aead_listen.ok_or("missing --aead-listen")?;
    let domain = domain.ok_or("--aead-listen requires --domain")?;
    let aname = aname.ok_or("--aead-listen requires --aname")?;
    let ctl_path = factotum_ctl
        .unwrap_or_else(|| meshsession::FACTOTUM_RPC.replace("/rpc", "/ctl"));
    let crl = Arc::new(
        meshsession::LiveCrl::for_domain(&domain, &ctl_path)
            .map_err(|error| format!("CRL for {domain}: {error}"))?,
    );
    crl.admit_new().map_err(|error| format!("CRL for {domain}: {error}"))?;
    let config = AeadConfig {
        domain: domain.clone(),
        aname: aname.clone(),
        max_msize: aead::DEFAULT_MSIZE,
        expected_peers,
        crl: Some(Arc::clone(&crl)),
    };
    let listener = TcpListener::bind(&addr).map_err(|error| format!("bind {addr}: {error}"))?;
    eprintln!(
        "fossilsrv: serving authenticated 9P2000.aead on {addr} domain {domain} aname {aname}"
    );
    for incoming in listener.incoming() {
        match incoming {
            Ok(mut conn) => {
                let read_half = match conn.try_clone() {
                    Ok(half) => half,
                    Err(error) => {
                        eprintln!("fossilsrv: connection clone: {error}");
                        continue;
                    }
                };
                let rpc = match meshsession::FileRpc::open(meshsession::FACTOTUM_RPC) {
                    Ok(rpc) => rpc,
                    Err(error) => {
                        eprintln!("fossilsrv: factotum: {error}");
                        continue;
                    }
                };
                let session = match aead::accept_session(&mut conn, rpc, &config) {
                    Ok(session) => session,
                    Err(error) => {
                        eprintln!("fossilsrv: connection refused: {error}");
                        continue;
                    }
                };
                let peer = aead::authenticated_peer(&session);
                let mut handler =
                    FossilHandler::new(fs, options, ctl.clone(), rbac_key).with_authenticated_peer(peer);
                let outcome =
                    aead::serve_sealed(session, read_half, conn, &mut handler, config.crl.clone());
                let stats = handler.stats();
                fs = match handler.into_fs() {
                    Some(fs) => fs,
                    None => {
                        eprintln!("fossilsrv: the filesystem was lost by a failed GC reopen");
                        return Err("filesystem lost".to_string());
                    }
                };
                match outcome {
                    Ok(()) => report_stats(show_stats, stats),
                    Err(error) => eprintln!("fossilsrv: connection: {error}"),
                }
            }
            Err(error) => eprintln!("fossilsrv: accept: {error}"),
        }
    }
    Ok(())
}

/// One conversation: the handler takes the filesystem and gives it back.
const FEAT_BURST_FENCED_WRITES: u32 = 1 << 5;

fn converse<S: Read + Write>(
    fs: FileFs,
    options: FsOptions,
    ctl: Vec<u8>,
    trust_key: Option<[u8; 32]>,
    conn: &mut S,
) -> (Option<FileFs>, std::result::Result<Stats, String>) {
    let mut handler = FossilHandler::new(fs, options, ctl, trust_key);
    let outcome = r9_9p::serve_with_features(conn, &mut handler, FEAT_BURST_FENCED_WRITES);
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

/// `--post-srv`: posted only, not mounted, the entry held by the server
/// as fossil's 9srv.c `srvFd` (`create(ORCLOSE|OWRITE, 0666)`).
fn post(name: &str) -> Post {
    Post::new(Some(name), None, postmount::MREPL).posting(Posting::Held(0o666))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[test]
    fn the_transport_is_named_once_and_the_budget_is_bounded() {
        assert!(run(None, &args(&["--stdio"])).is_err());
        assert!(run(None, &args(&["--dev", "/tmp/nope", "--stdio", "--listen", "x:1"])).is_err());
        assert!(run(None, &args(&["--dev", "/tmp/nope", "--stdio", "--post-srv", "x"])).is_err());
        assert!(run(None, &args(&["--dev", "/tmp/nope", "--stdio", "--budget", "15"])).is_err());
        assert!(run(None, &args(&["--dev", "/tmp/nope", "--bogus"])).is_err());
    }

    #[test]
    fn cleartext_listen_is_refused_and_aead_listen_requires_its_contract() {
        let plain = run(None, &args(&["--dev", "/tmp/nope", "--listen", "127.0.0.1:5640"]));
        assert!(plain.unwrap_err().contains("cleartext --listen is disabled"));
        let missing = run(None, &args(&["--dev", "/tmp/nope", "--aead-listen", "127.0.0.1:5640"]));
        assert!(missing.unwrap_err().contains("--domain"));
        let bad_peer = run(
            None,
            &args(&[
                "--dev", "/tmp/nope", "--aead-listen", "127.0.0.1:5640",
                "--domain", "lab.r9", "--aname", "fossil", "--expected-peer", "nothex",
            ]),
        );
        assert!(bad_peer.unwrap_err().contains("32 hex"));
    }

    #[test]
    fn a_posting_server_detaches_before_it_opens_the_device() {
        let argv = args(&["--dev", "/nonexistent/dev", "--post-srv", "f"]);
        let detached = run(None, &argv).unwrap_err();
        assert!(detached.contains("r9 target"), "{detached}");
        let child = run(Some(post("f").child()), &argv).unwrap_err();
        assert!(child.contains("/nonexistent/dev"), "{child}");
        assert_eq!(post("f").child().marker(), "--child=666/f");
    }
}
