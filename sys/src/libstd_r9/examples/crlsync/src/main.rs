//! `auth/crlsync [-1] [-i secs] [-k keys] [-d root] dom[=srcdir] ...`
//!
//! * `-1`: one pass, then exit (status: every domain synced);
//! * `-i secs`: the poll interval (default 600);
//! * `-k keys`: where the canonical `mesh_ca` pins are read (default
//!   `/mnt/factotum/ctl`; a `login.keys` file works too);
//! * `-d root`: the install root (default `/n/dom`);
//! * `dom=srcdir`: the directory holding the authority's `revoked.roar`
//!   (default `/n/authdom/<dom>`).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::time::Duration;

use crlsync::{DOMROOT, Domain, Synced, Syncer, root_pin_from_ctl};

const USAGE: &str = "usage: auth/crlsync [-1] [-i secs] [-k keys] [-d root] dom[=srcdir] ...";

struct Options {
    once: bool,
    every: Duration,
    keys: String,
    root: PathBuf,
    doms: Vec<String>,
}

fn options(args: &[String]) -> Result<Options, String> {
    let mut o = Options {
        once: false,
        every: Duration::from_secs(600),
        keys: "/mnt/factotum/ctl".to_string(),
        root: PathBuf::from(DOMROOT),
        doms: Vec::new(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or_else(|| USAGE.to_string());
        match a.as_str() {
            "-1" => o.once = true,
            "-i" => {
                let secs = value()?.parse::<u64>().map_err(|_| USAGE.to_string())?;
                o.every = Duration::from_secs(secs.max(1));
            }
            "-k" => o.keys = value()?,
            "-d" => o.root = PathBuf::from(value()?),
            flag if flag.starts_with('-') => return Err(USAGE.to_string()),
            dom => o.doms.push(dom.to_string()),
        }
    }
    if o.doms.is_empty() {
        return Err(USAGE.to_string());
    }
    Ok(o)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let o = options(&args).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });
    let keys = std::fs::read_to_string(&o.keys).unwrap_or_else(|e| {
        eprintln!("crlsync: {}: {e}", o.keys);
        std::process::exit(1);
    });
    let mut syncers = Vec::new();
    for arg in &o.doms {
        let domain = Domain::parse(arg, &o.root).unwrap_or_else(|e| {
            eprintln!("crlsync: {e}");
            std::process::exit(1);
        });
        let root = root_pin_from_ctl(&keys, &domain.dom).unwrap_or_else(|e| {
            eprintln!("crlsync: {e} in {}", o.keys);
            std::process::exit(1);
        });
        let syncer = Syncer::open(domain, root).unwrap_or_else(|e| {
            eprintln!("crlsync: {e}");
            std::process::exit(1);
        });
        syncers.push((syncer, None::<String>));
    }
    loop {
        let mut all = true;
        for (s, said) in &mut syncers {
            match s.sync() {
                Ok(Synced::Installed { seq, epoch }) => {
                    eprintln!("crlsync: {} seq {seq} epoch {epoch} installed", s.domain.dom);
                    *said = None;
                }
                Ok(Synced::Confirmed { .. }) => *said = None,
                Err(e) => {
                    all = false;
                    if said.as_deref() != Some(&e) {
                        eprintln!("crlsync: {}: {e}", s.domain.dom);
                        *said = Some(e);
                    }
                }
            }
        }
        if o.once {
            std::process::exit(if all { 0 } else { 1 });
        }
        std::thread::sleep(o.every);
    }
}
