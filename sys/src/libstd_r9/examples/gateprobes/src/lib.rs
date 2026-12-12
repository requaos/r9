//! `gateprobes` — the Harvey kernel/gate probes, one multi-call binary.
//!
//! As `tcpecho`, `fpprobe`… (the name the program was run under) it is
//! that probe; as `gateprobes <probe> …` it names the probe first.  `-l`
//! lists the names it answers to.  The markers are the Harvey C probes'
//! own, so an expect script cannot tell the port from the donor.
//!
//! The probe bodies are ordinary safe `std`.  The one file that cannot be
//! is [`arch_probe`](../src/arch_probe.rs): `fpprobe` reads and writes the
//! FP/SIMD register file with the architecture's own save/restore
//! instructions.  It lives in the binary crate, behind a safe
//! [`FpBackend`] interface, and this library still says
//! `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::io::Write;

pub mod args;
pub mod auth;
pub mod fp;
pub mod model;
pub mod probes;

pub use fp::{FpBackend, FpDiff};
pub use model::ModelFp;

/// Every public probe, in the order `-l` prints them.
pub const PROBES: &[&str] = &[
    "hello",
    "stacksmoke",
    "smokefork",
    "smokenote",
    "smokesleep",
    "forkstress",
    "brkprobe",
    "cexecprobe",
    "rcloseprobe",
    "rfdprobe",
    "churncats",
    "churnmark",
    "churnsem",
    "randread",
    "tcpecho",
    "svctcpecho",
    "tcpblast",
    "netblast",
    "sslprobe",
    "cpuprobe",
    "authprobe",
    "fpprobe",
    "disktest",
    "tdraw",
];

/// The staged H-prefixed names the Harvey manifests give four probes.
pub const ALIASES: &[(&str, &str)] = &[
    ("hauthprobe", "authprobe"),
    ("hsvctcpecho", "svctcpecho"),
    ("hdisktest", "disktest"),
    ("htdraw", "tdraw"),
];

/// The probe a name answers to, its H-prefixed staging name included.
pub fn canonical(name: &str) -> Option<&'static str> {
    if let Some(probe) = PROBES.iter().find(|probe| **probe == name) {
        return Some(probe);
    }
    ALIASES.iter().find(|(alias, _)| *alias == name).map(|(_, probe)| *probe)
}

/// Internal one-shot arms a probe forks into itself.
pub const INTERNAL: &[&str] =
    &["smokefork-child", "smokesleep-alarm", "rcloseprobe-exit-child", "cexecprobe-child"];

/// The program's own path, as `argv[0]` carries it; a bare name is taken
/// through the `/bin` union, where the probe was staged.
pub fn self_path(probe: &str) -> std::path::PathBuf {
    match std::env::current_exe() {
        Ok(path) if path.is_absolute() || path.components().count() > 1 => path,
        _ => std::path::PathBuf::from("/bin").join(probe),
    }
}

/// Whether `name` is a probe or an internal arm.
pub fn is_known(name: &str) -> bool {
    canonical(name).is_some() || INTERNAL.contains(&name)
}

/// Run one probe.  `entry` is `fpprobe`'s register image taken before any
/// other code ran; the other probes ignore it.  `Err` is the process
/// status the donor probe would have exited with.
pub fn run(
    probe: &str,
    args: &[String],
    out: &mut dyn Write,
    fp: &dyn FpBackend,
    entry: &[u8],
) -> Result<(), String> {
    match probe {
        "hello" => probes::smoke::hello(args, out),
        "stacksmoke" => probes::smoke::stacksmoke(args, out),
        "smokefork" => probes::smoke::smokefork(args, out),
        "smokenote" => probes::smoke::smokenote(args, out),
        "smokesleep" => probes::smoke::smokesleep(args, out),
        "forkstress" => probes::smoke::forkstress(args, out),
        "brkprobe" => probes::mem::brkprobe(args, out),
        "cexecprobe" => probes::fd::cexecprobe(args, out),
        "rcloseprobe" => probes::fd::rcloseprobe(args, out),
        "rfdprobe" => probes::fd::rfdprobe(args, out),
        "churncats" => probes::fd::churncats(args, out),
        "churnmark" => probes::mem::churnmark(args, out),
        "churnsem" => probes::mem::churnsem(args, out),
        "randread" => probes::mem::randread(args, out),
        "tcpecho" => probes::net::tcpecho(args, out),
        "svctcpecho" => probes::net::svctcpecho(args, out),
        "tcpblast" => probes::net::tcpblast(args, out),
        "netblast" => probes::net::netblast(args, out),
        "sslprobe" => probes::ssl::sslprobe(args, out),
        "cpuprobe" => probes::cpu::cpuprobe(args, out),
        "authprobe" => probes::auth::authprobe(args, out),
        "fpprobe" => fp::run(args, out, fp, entry),
        "disktest" => probes::disk::disktest(args, out),
        "tdraw" => probes::draw::tdraw(args, out),
        "smokefork-child" => writeln!(out, "smokefork: child running").map_err(|e| e.to_string()),
        "smokesleep-alarm" => probes::smoke::smokesleep_alarm(args, out),
        "rcloseprobe-exit-child" => probes::fd::rcloseprobe_exit_child(args, out),
        "cexecprobe-child" => probes::fd::cexecprobe_child(args, out),
        other => Err(format!("gateprobes: unknown probe {other}")),
    }
}
