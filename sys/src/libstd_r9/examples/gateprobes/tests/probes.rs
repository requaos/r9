//! Host-side checks over the marker shapes and the portable probe logic.

use gateprobes::ModelFp;
use gateprobes::probes::{fd, mem, net, smoke};

fn run(probe: &str) -> (Result<(), String>, String) {
    run_args(probe, &[])
}

fn run_args(probe: &str, args: &[&str]) -> (Result<(), String>, String) {
    let fp = ModelFp::default();
    let mut out = Vec::new();
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let result = gateprobes::run(probe, &args, &mut out, &fp, &[]);
    (result, String::from_utf8(out).unwrap())
}

#[test]
fn every_deliverable_probe_is_registered_once() {
    assert_eq!(gateprobes::PROBES.len(), 24);
    for probe in gateprobes::PROBES {
        assert!(gateprobes::is_known(probe), "{probe}");
    }
    let mut sorted = gateprobes::PROBES.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), gateprobes::PROBES.len());
}

#[test]
fn the_smoke_markers_are_the_donor_lines() {
    let (result, text) = run("hello");
    assert!(result.is_ok());
    assert!(text == "hello aarch64 harvey\n" || text == "hello amd64 harvey\n");

    let (result, text) = run("stacksmoke");
    assert!(result.is_ok());
    assert_eq!(text, "stacksmoke: depth 64 ok, checksum 2088960\n");

    let (result, text) = run("churnmark");
    assert!(result.is_ok());
    assert_eq!(text, "churnmark: ready\n");

    let (result, text) = run("churnsem");
    assert!(result.is_ok());
    assert_eq!(text, "churngate: semgen 4 contenders done\n");

    let (result, text) = run("smokenote");
    assert!(result.is_ok());
    assert_eq!(text, "smokenote: got note smoke\nsmokenote: resumed\n");

    let (result, text) = run("smokesleep");
    assert!(result.is_ok());
    assert_eq!(text, "smokesleep: got note alarm\nsmokesleep: interrupted\n");
}

#[test]
fn fork_and_fd_logic_keep_their_markers() {
    let mut out = Vec::new();
    smoke::forkstress(&["-n".into(), "2".into()], &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("forkstress: start 2 forks"));
    assert!(text.ends_with("forkstress: ok 2 forks\n"));

    let mut out = Vec::new();
    fd::rfdprobe(&["-s".into()], &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "rfdprobe: share ok\n");
}

#[test]
fn the_loopback_echo_and_blast_share_one_path() {
    use std::net::{TcpListener, TcpStream};
    use std::thread;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut read = stream.try_clone().unwrap();
        let mut write = stream;
        net::echo_conn(&mut read, &mut write).unwrap();
    });
    let client = TcpStream::connect(at).unwrap();
    let mut out = Vec::new();
    net::blast_rounds(client, 1, &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "tcpblast: round 0 ok\ntcpblast: done 1 rounds\n");
    let _ = server.join();
}

#[test]
fn the_libtest_markers_are_the_donor_lines() {
    let path = std::env::temp_dir().join(format!("gateprobes-libtest-{}", std::process::id()));
    std::fs::File::create(&path).unwrap().set_len(1_048_576).unwrap();
    let name = path.to_string_lossy().into_owned();
    let (result, text) = run_args("disktest", &[&name]);
    assert!(result.is_ok());
    assert_eq!(text, "1 64 32 from guess\n");
    let _ = std::fs::remove_file(&path);

    let (result, text) = run_args("tdraw", &["0", "0", "8", "8", "32"]);
    assert!(result.is_ok());
    assert_eq!(text, "4n");
}

#[test]
fn sslprobe_round_trips_on_loopback() {
    let (result, text) = run("sslprobe");
    assert!(result.is_ok());
    assert_eq!(text, "sslprobe: ok roundtrip\n");
}

#[test]
fn the_close_and_note_arms_are_explicit() {
    assert_eq!(fd::cexec_verdict(false, true), "ok");
    assert_eq!(fd::cexec_verdict(true, true), "leak");
    assert_eq!(fd::cexec_verdict(false, false), "lost");

    let mut out = Vec::new();
    mem::churnmark(&[], &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "churnmark: ready\n");
}
