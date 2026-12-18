//! Host tests for `migctl` target selection, drain planning and CLI parsing.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::cert::RoaringSet;
use migctl::cli::{Command, parse};
use migctl::discovery::{
    Health, Peer, ProcessEntry, SelectorPolicy, drain_candidates, load_peers, parse_descriptor,
    parse_status, plan_drain, read_revoked_serials, scan_proc, select_target,
};
use port::migration_wire::{PROC_SEC_NOSWAP, PROC_SEC_PRIVATE};

fn peer(
    node: &str,
    arch: &str,
    ram_free_mb: u64,
    groups: u64,
    health: Health,
    latency_ms: u32,
    serial: u32,
) -> Peer {
    Peer {
        node_hex: node.to_string(),
        arch: arch.to_string(),
        ram_free_mb,
        groups_mask: groups,
        cert_serial: Some(serial),
        health,
        latency_ms,
        venus: false,
        vm: false,
        revoked: false,
    }
}

fn tempdir(tag: &str) -> PathBuf {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let path = std::env::temp_dir().join(format!("migctl-{tag}-{}-{nanos}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn selector_filters_arch_health_revocation_headroom_and_groups() {
    let peers = vec![
        peer("aa", "x86_64", 2048, 0xF, Health::Healthy, 30, 1),
        peer("bb", "x86_64", 4096, 0xF, Health::Unhealthy, 5, 2),
        peer("cc", "aarch64", 8192, 0xF, Health::Healthy, 2, 3),
        peer("dd", "x86_64", 4096, 0xF, Health::Healthy, 40, 4),
        peer("ee", "x86_64", 4096, 0xF, Health::Healthy, 10, 9),
        peer("ff", "x86_64", 16, 0xF, Health::Healthy, 1, 6),
        peer("99", "x86_64", 4096, 0x1, Health::Healthy, 1, 7),
    ];
    let mut policy = SelectorPolicy::new("x86_64");
    policy.required_groups = 0x8;
    policy.min_ram_free_mb = 256;
    policy.revoked_serials.insert(9);

    let selected = select_target(&peers, &policy).expect("a target");
    assert_eq!(selected.node_hex, "dd", "highest RAM, then lowest latency");
    assert_eq!(selected.ram_free_mb, 4096);
    assert_eq!(selected.latency_ms, 40);

    policy.min_ram_free_mb = 4096;
    assert_eq!(select_target(&peers, &policy).unwrap().node_hex, "dd");

    policy.required_groups = 0x10;
    assert!(select_target(&peers, &policy).is_none());
}

#[test]
fn descriptor_and_status_parsers_read_beacon_attributes() {
    let peer = parse_descriptor(
        "00112233445566778899aabbccddeeff",
        "arch=x86-64,ram_free_mb=1536,venus=1,vm=1,req_group=0x0008,serial=42",
    )
    .expect("descriptor");
    assert_eq!(peer.arch, "x86_64");
    assert_eq!(peer.ram_free_mb, 1536);
    assert_eq!(peer.groups_mask, 8);
    assert_eq!(peer.cert_serial, Some(42));
    assert!(peer.venus);
    assert!(peer.vm);

    assert_eq!(parse_status("healthy latency_ms=17\n"), (Health::Healthy, 17));
    assert_eq!(parse_status("unhealthy\n"), (Health::Unhealthy, 0));
    assert_eq!(parse_status("dead\n"), (Health::Dead, 0));
    assert_eq!(parse_status("healthy,latency=3"), (Health::Healthy, 3));
}

#[test]
fn revoked_roar_header_and_body_are_read() {
    let dir = tempdir("roar");
    let body = RoaringSet::from_values([7u32, 42]).to_bytes();
    let mut raw = vec![0u8; 144];
    raw[0..4].copy_from_slice(b"R9CR");
    raw[40..44].copy_from_slice(&(body.len() as u32).to_le_bytes());
    raw.extend_from_slice(&body);
    let path = dir.join("revoked.roar");
    fs::write(&path, &raw).unwrap();
    let revoked = read_revoked_serials(&path).unwrap();
    assert_eq!(revoked, BTreeSet::from([7, 42]));
    assert!(!revoked.contains(&8));
    fs::remove_dir_all(&dir).ok();
}

#[test]
fn load_peers_reads_descriptors_status_and_crl() {
    let root = tempdir("load");
    let discovery = root.join("services").join("cpu").join("mig");
    let status_dir = root.join("srv");
    fs::create_dir_all(&discovery).unwrap();
    fs::create_dir_all(&status_dir).unwrap();

    fs::write(discovery.join("aa"), "arch=x86_64,ram_free_mb=512,serial=1,req_group=0x8\n")
        .unwrap();
    fs::write(status_dir.join("aa_cpu_mig.status"), "healthy latency_ms=20\n").unwrap();
    fs::write(discovery.join("bb"), "arch=x86_64,ram_free_mb=4096,serial=2,req_group=0x8\n")
        .unwrap();
    fs::write(status_dir.join("bb_cpu_mig.status"), "unhealthy\n").unwrap();
    fs::write(discovery.join("cc"), "arch=aarch64,ram_free_mb=8192,serial=3,req_group=0x8\n")
        .unwrap();
    fs::write(status_dir.join("cc_cpu_mig.status"), "healthy latency_ms=5\n").unwrap();
    fs::write(discovery.join("dd"), "arch=x86_64,ram_free_mb=1024,serial=4,req_group=0x8\n")
        .unwrap();
    fs::write(status_dir.join("dd_cpu_mig.status"), "healthy latency_ms=10\n").unwrap();

    let body = RoaringSet::from_values([1u32]).to_bytes();
    let mut raw = vec![0u8; 144];
    raw[0..4].copy_from_slice(b"R9CR");
    raw[40..44].copy_from_slice(&(body.len() as u32).to_le_bytes());
    raw.extend_from_slice(&body);
    let revoked_path = root.join("revoked.roar");
    fs::write(&revoked_path, &raw).unwrap();

    let peers = load_peers(&discovery, &status_dir, Some(&revoked_path)).unwrap();
    assert_eq!(peers.len(), 4);
    let aa = peers.iter().find(|p| p.node_hex == "aa").unwrap();
    assert!(aa.revoked, "serial 1 is revoked");
    assert_eq!(aa.health, Health::Healthy);
    assert_eq!(aa.latency_ms, 20);
    let bb = peers.iter().find(|p| p.node_hex == "bb").unwrap();
    assert_eq!(bb.health, Health::Unhealthy);

    let mut policy = SelectorPolicy::new("x86_64");
    policy.required_groups = 0x8;
    policy.min_ram_free_mb = 256;
    policy.revoked_serials = read_revoked_serials(&revoked_path).unwrap();
    let selected = select_target(&peers, &policy).expect("dd is the only healthy x86_64");
    assert_eq!(selected.node_hex, "dd");
    fs::remove_dir_all(&root).ok();
}

#[test]
fn drain_skips_factotum_private_noswap_and_foreign_arch() {
    let peers = vec![
        peer("aa", "x86_64", 2048, 0xF, Health::Healthy, 30, 1),
        peer("bb", "aarch64", 4096, 0xF, Health::Healthy, 2, 2),
        peer("cc", "x86_64", 512, 0xF, Health::Healthy, 5, 3),
    ];
    let mut policy = SelectorPolicy::new("x86_64");
    policy.required_groups = 0x8;
    policy.min_ram_free_mb = 256;
    let processes = vec![
        ProcessEntry { pid: 10, sec_flags: 0, arch: Some("x86_64".into()) },
        ProcessEntry {
            pid: 1,
            sec_flags: PROC_SEC_PRIVATE | PROC_SEC_NOSWAP,
            arch: Some("x86_64".into()),
        },
        ProcessEntry { pid: 2, sec_flags: PROC_SEC_NOSWAP, arch: None },
        ProcessEntry { pid: 13, sec_flags: 0, arch: Some("aarch64".into()) },
        ProcessEntry { pid: 14, sec_flags: 0, arch: None },
    ];
    assert_eq!(drain_candidates(&processes, "x86_64"), vec![10, 14]);
    let plan = plan_drain(&peers, &policy, &processes, None).expect("drain plan");
    assert_eq!(plan.target.node_hex, "aa");
    assert_eq!(plan.pids, vec![10, 14]);
    let explicit = plan_drain(&peers, &policy, &processes, Some("cc")).unwrap();
    assert_eq!(explicit.target.node_hex, "cc");
    assert!(plan_drain(&peers, &policy, &processes, Some("bb")).is_err());
}

#[test]
fn scan_proc_reads_sec_flags_and_skips_unreadable_ctl() {
    let root = tempdir("proc");
    for (pid, ctl) in [
        ("10", Some("sec_flags=0x0\narch=x86_64\n")),
        ("1", Some("sec_flags=0x0c\narch=x86_64\n")),
        ("2", None),
    ] {
        let dir = root.join(pid);
        fs::create_dir_all(&dir).unwrap();
        if let Some(text) = ctl {
            fs::write(dir.join("ctl"), text).unwrap();
        }
    }
    let processes = scan_proc(&root).unwrap();
    assert_eq!(processes.len(), 2, "pid 2 has no readable ctl");
    assert_eq!(drain_candidates(&processes, "x86_64"), vec![10]);
    fs::remove_dir_all(&root).ok();
}

#[test]
fn control_writes_requests_and_reads_status() {
    let root = tempdir("ctl");
    fs::write(root.join("status"), "sid=1 state=Committed rounds=2\n").unwrap();
    assert!(migctl::control_status(&root).unwrap().contains("state=Committed"));
    migctl::request_migrate(&root, 42, "aa").unwrap();
    migctl::request_drain(&root, "aa", &[10, 14]).unwrap();
    let log = fs::read_to_string(root.join("ctl")).unwrap();
    assert_eq!(
        log,
        "migrate pid=42 target=aa\n\
         drain target=aa\n\
         migrate pid=10 target=aa\n\
         migrate pid=14 target=aa\n"
    );
    assert_eq!(
        migctl::control::filter_session("sid=1 state=Committed\nsid=2 state=Staging\n", "2"),
        "sid=2 state=Staging\n"
    );
    fs::remove_dir_all(&root).ok();
}

#[test]
fn cli_parses_migrate_move_drain_status() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        parse(&args(&["migrate", "42", "aa"])).unwrap().command,
        Command::Migrate { pid: 42, target: "aa".into() }
    );
    assert_eq!(
        parse(&args(&["move", "7", "--to", "auto"])).unwrap().command,
        Command::Move { pid: 7, target: "auto".into() }
    );
    let cli = parse(&args(&["drain", "--target", "aa", "--dry-run"])).unwrap();
    assert_eq!(cli.command, Command::Drain { target: Some("aa".into()), dry_run: true });
    assert_eq!(cli.options.target.as_deref(), Some("aa"));
    assert_eq!(
        parse(&args(&["status", "3"])).unwrap().command,
        Command::Status { sid: Some("3".into()) }
    );
    assert!(parse(&args(&["wat"])).is_err());
    assert!(parse(&args(&["drain", "--bogus"])).is_err());
}

#[test]
fn move_to_ip_port_targets_the_live_migration_path() {
    assert!(migctl::control::is_live_endpoint("169.254.9.2:564"));
    assert!(migctl::control::is_live_endpoint("127.0.0.1:564"));
    assert!(!migctl::control::is_live_endpoint("aabbccddeeff00112233445566778899"));
    assert!(!migctl::control::is_live_endpoint("auto"));
    let args = migctl::control::live_migrate_args(42, "169.254.9.2:564");
    assert_eq!(args, vec!["--migrate", "42", "--to", "169.254.9.2:564"]);
    let cli = parse(&["move".to_string(), "42".to_string(), "--to".to_string(), "169.254.9.2:564".to_string()]).unwrap();
    assert_eq!(cli.command, Command::Move { pid: 42, target: "169.254.9.2:564".into() });
}

#[test]
fn fail_closed_crl_sec_flags_serial_overflow_and_ctl_injection() {
    // Missing explicit CRL file must fail closed in load_peers.
    let root = tempdir("failclosed");
    let discovery = root.join("disc");
    let status = root.join("srv");
    fs::create_dir_all(&discovery).unwrap();
    fs::create_dir_all(&status).unwrap();
    assert!(
        load_peers(&discovery, &status, Some(&root.join("missing.roar"))).is_err(),
        "missing explicit CRL must fail closed"
    );

    // Oversized cert_serial (> u32::MAX) must fail rather than truncating via `as u32`.
    assert!(parse_descriptor("aa", "arch=x86_64,serial=4294967297").is_err());

    // When a CRL is active, a peer missing cert_serial must not bypass CRL checks.
    let mut no_serial = peer("aa", "x86_64", 4096, 0xF, Health::Healthy, 1, 0);
    no_serial.cert_serial = None;
    let mut policy = SelectorPolicy::new("x86_64");
    policy.revoked_serials.insert(9);
    assert!(select_target(&[no_serial], &policy).is_none());

    // scan_proc must fail closed on missing or malformed sec_flags (never default to 0).
    let proc_root = root.join("proc");
    for (pid, ctl) in [
        ("10", "sec_flags=0x0\narch=x86_64\n"),
        ("11", "arch=x86_64\n"),
        ("12", "sec_flags=notanumber\narch=x86_64\n"),
        ("13", "sec_flags=0x100000000\narch=x86_64\n"),
    ] {
        let dir = proc_root.join(pid);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ctl"), ctl).unwrap();
    }
    let scanned = scan_proc(&proc_root).unwrap();
    assert_eq!(scanned.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![10]);

    // request_migrate and request_drain must reject newline/whitespace injection in target.
    assert!(migctl::request_migrate(&root, 42, "aa\ndrain target=bb").is_err());
    assert!(migctl::request_drain(&root, "aa bb", &[10]).is_err());
    assert!(migctl::request_migrate(&root, 42, "").is_err());

    fs::remove_dir_all(&root).ok();
}
