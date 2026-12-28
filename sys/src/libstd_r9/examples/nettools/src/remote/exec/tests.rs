//! Strict CLI/config parsing and canonical `rx`/`rexexec` record tests.

use super::*;
use std::io::{Cursor, Read, Write};
use std::sync::{Arc, Mutex};

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

fn rx_valid() -> Vec<String> {
    args(&["-l", "glenda", "-k", "profile=rexec", "net!127.0.0.1", "echo", "hi"])
}

fn rexec_valid() -> Vec<String> {
    let hex = "11".repeat(32);
    let digest = "22".repeat(32);
    args(&[
        "dom=consumer.test",
        "service=rexec",
        "user=glenda",
        "uid=9007199254740993",
        "profile=rexec",
        "rpc=/mnt/factotum/rpc",
        "publication=/tmp/publication",
        "receipt=/tmp/publication/current.ack",
        &format!("witness={hex}"),
        &format!("node_digest={digest}"),
        "epoch_floor=1",
    ])
}

fn without_field(field: &str) -> Vec<String> {
    rexec_valid().into_iter().filter(|a| !a.starts_with(&format!("{field}="))).collect()
}

fn replacing(field: &str, value: &str) -> Vec<String> {
    rexec_valid()
        .into_iter()
        .map(|a| {
            if a.starts_with(&format!("{field}=")) {
                format!("{field}={value}")
            } else {
                a
            }
        })
        .collect()
}

#[test]
fn rx_cli_strict_parsing_and_claim_assertion() {
    let config = RxConfig::parse(&rx_valid(), "glenda-default").unwrap();
    assert_eq!(config.claimed_user, "glenda");
    assert_eq!(config.profile, "rexec");
    assert_eq!(config.host, "127.0.0.1");
    assert_eq!(config.port, REXEXEC_PORT);
    assert_eq!(config.command, "echo hi");

    // Attached and detached forms (including multi-token -k specs).
    for argv in [
        args(&["-lglenda", "-kprofile=rexec", "net!h", "echo", "hi"]),
        args(&["-l", "glenda", "-k", "profile=rexec", "net!h", "echo", "hi"]),
        args(&["-kprofile=rexec user=glenda", "-lglenda", "net!h", "echo", "hi"]),
        args(&["-k", "profile=rexec", "user=glenda", "-l", "glenda", "net!h", "echo", "hi"]),
        args(&["-k", "profile=rexec user=glenda", "-lglenda", "--", "net!h", "echo", "hi"]),
    ] {
        let c = RxConfig::parse(&argv, "other").unwrap();
        assert_eq!(c.claimed_user, "glenda", "{argv:?}");
        assert_eq!(c.profile, "rexec", "{argv:?}");
        assert_eq!(c.command, "echo hi", "{argv:?}");
    }
    // Default claimed user comes from the local user; user= must match it.
    let c = RxConfig::parse(&args(&["-k", "profile=rexec user=glenda", "net!h", "echo"]), "glenda")
        .unwrap();
    assert_eq!(c.claimed_user, "glenda");
    let c = RxConfig::parse(&args(&["-k", "profile=rexec", "net!h", "echo"]), "glenda").unwrap();
    assert_eq!(c.claimed_user, "glenda");
    // No -l: the default local claim must still match an explicit user=.
    let err = RxConfig::parse(
        &args(&["-k", "profile=rexec user=glenda", "net!h", "echo"]),
        "other",
    )
    .unwrap_err();
    assert!(err.contains("user= does not match the claimed user"), "{err}");

    // `--` permits dashed command operands; the command is a single-space join.
    let c = RxConfig::parse(
        &args(&["-l", "glenda", "-k", "profile=rexec", "--", "net!host", "-x", "--flag", "a b"]),
        "glenda",
    )
    .unwrap();
    assert_eq!(c.host, "host");
    assert_eq!(c.command, "-x --flag a b");
    let c = RxConfig::parse(
        &args(&["-l", "glenda", "-k", "profile=rexec", "net!host", "--", "-x"]),
        "glenda",
    )
    .unwrap();
    assert_eq!(c.command, "-- -x");

    // Duplicate flags, duplicate attributes, unknown flags/attrs, missing values.
    for argv in [
        args(&["-l", "glenda", "-l", "glenda", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-lglenda", "-lglenda", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-l", "glenda", "-k", "profile=rexec", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-l", "glenda", "-k", "profile=rexec profile=other", "net!h", "echo"]),
        args(&["-l", "glenda", "-k", "profile=rexec user=glenda user=glenda", "net!h", "echo"]),
        args(&["-x", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-e", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-T", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-r", "-k", "profile=rexec", "net!h", "echo"]),
        args(&["-l"]),
        args(&["-k"]),
        args(&["-l", ""]),
        args(&["-k", ""]),
        args(&["-l", "glenda", "-k", "profile=", "net!h", "echo"]),
        args(&["-l", "glenda", "-k", "=x", "net!h", "echo"]),
        args(&["-l", "glenda", "-k", "profile=bad/name", "net!h", "echo"]),
        args(&["-l", "glenda", "-k", "profile=rexec", "net!h"]),
        args(&["-l", "glenda", "-k", "profile=rexec", "net!h", ""]),
        args(&["-l", "glenda", "-k", "profile=rexec", "net!h", "   "]),
        args(&["-l", "glenda", "-k", "profile=rexec", "net!h", "echo\0hi"]),
        args(&["-l", "glenda", "-k", "profile=rexec"]),
        args(&["-l", "none", "-k", "profile=rexec", "net!h", "echo"]),
    ] {
        assert!(RxConfig::parse(&argv, "glenda").is_err(), "{argv:?}");
    }

    // Claim mismatch and legacy selectors.
    for spec in [
        "profile=rexec user=bob",
        "profile=rexec dom=lab.r9",
        "profile=rexec node=peer",
        "profile=rexec mask=0x1",
        "profile=rexec key=secret",
        "profile=rexec keyspec=profile=rexec",
        "profile=rexec proto=mesh_id",
        "profile=rexec proto=mesh_id_v2",
        "profile=rexec groups_mask=1",
        "profile=rexec user=glenda extra",
    ] {
        let argv = args(&["-l", "glenda", "-k", spec, "net!h", "echo"]);
        assert!(RxConfig::parse(&argv, "glenda").is_err(), "{spec}");
    }

    // Exact CMD ceiling: 65,536 bytes accepted, 65,537 rejected.
    let max_cmd = "a".repeat(wire::MAX);
    let argv = args(&["-l", "glenda", "-k", "profile=rexec", "net!h", &max_cmd]);
    let c = RxConfig::parse(&argv, "glenda").unwrap();
    assert_eq!(c.command.len(), wire::MAX);
    let too_long = "a".repeat(wire::MAX + 1);
    let argv = args(&["-l", "glenda", "-k", "profile=rexec", "net!h", &too_long]);
    assert!(RxConfig::parse(&argv, "glenda").is_err());

    // Dial forms retain default 17009 and explicit port forms.
    for (dial, host, port) in [
        ("net!host!1", "host", 1u16),
        ("net!host", "host", REXEXEC_PORT),
        ("host:2", "host", 2),
        ("host", "host", REXEXEC_PORT),
        ("[::1]:3", "::1", 3),
    ] {
        assert_eq!(dial_parts(dial, REXEXEC_PORT), Ok((host.into(), port)));
    }
    for dial in ["", "!", "tcp!", "!h", "net!host!", "net!host!1!2", "host:notaport", "bad host"] {
        assert!(dial_parts(dial, REXEXEC_PORT).is_err(), "{dial:?}");
    }
}

#[test]
fn rexexec_server_strict_config_and_legacy_rejection() {
    let config = RexecConfig::parse(&rexec_valid()).unwrap();
    assert_eq!(config.domain, "consumer.test");
    assert_eq!(config.service, Service::Rexec);
    assert_eq!(config.user, "glenda");
    assert_eq!(config.uid, 9007199254740993);
    assert_eq!(config.profile, "rexec");
    assert_eq!(config.rpc, "/mnt/factotum/rpc");
    assert_eq!(config.epoch_floor, 1);
    assert_eq!(config.witness, [0x11; 32]);
    assert_eq!(config.node_digest, [0x22; 32]);
    let profile = config.profile().unwrap();
    assert_eq!(profile.service, Service::Rexec);
    assert_eq!(profile.user, "glenda");
    assert_eq!(profile.uid.get(), 9007199254740993);
    assert_eq!(profile.name, "rexec");
    assert_eq!(profile.export_root, None);

    // service= may be omitted (normalizes to Service::Rexec) and explicit
    // service=rexec is the same canonical config.
    let omitted = without_field("service");
    let c = RexecConfig::parse(&omitted).unwrap();
    assert_eq!(c.service, Service::Rexec);
    assert_eq!(c.profile().unwrap().service, Service::Rexec);
    assert_eq!(c, RexecConfig { service: Service::Rexec, ..config.clone() });
    let mut duplicate_service = rexec_valid();
    duplicate_service.push("service=rexec".into());
    assert!(RexecConfig::parse(&duplicate_service).is_err());

    for field in [
        "dom",
        "user",
        "uid",
        "profile",
        "rpc",
        "publication",
        "receipt",
        "witness",
        "node_digest",
        "epoch_floor",
    ] {
        assert!(
            RexecConfig::parse(&without_field(field)).is_err(),
            "missing {field} must be rejected"
        );
    }
    let duplicates: Vec<String> = vec![
        "dom=consumer.test".into(),
        "user=glenda".into(),
        format!("uid={}", 9007199254740993u64),
        "profile=rexec".into(),
        "rpc=/mnt/factotum/rpc".into(),
        "publication=/tmp/publication".into(),
        "receipt=/tmp/publication/current.ack".into(),
        format!("witness={}", "11".repeat(32)),
        format!("node_digest={}", "22".repeat(32)),
        "epoch_floor=1".into(),
    ];
    for duplicate in duplicates {
        let mut argv = rexec_valid();
        argv.push(duplicate.clone());
        assert!(RexecConfig::parse(&argv).is_err(), "duplicate {duplicate}");
    }

    let mut bad_configs = Vec::new();
    for (field, value) in [
        ("dom", ""),
        ("dom", "bad domain"),
        ("dom", "bad\n"),
        ("dom", "$dom"),
        ("dom", "lab.$dom"),
        ("dom", "a..b"),
        ("dom", ".a"),
        ("dom", "a."),
        ("dom", "a.."),
        ("dom", "-a"),
        ("dom", "a-.b"),
        ("dom", "a/b"),
        ("dom", "a_b"),
        ("dom", "a:b"),
        ("service", "cpu"),
        ("service", "import"),
        ("service", "other"),
        ("uid", "0"),
        ("uid", "-1"),
        ("uid", "18446744073709551616"),
        ("user", "root"),
        ("user", "none"),
        ("user", "a/b"),
        ("user", "bad name"),
        ("profile", "bad/name"),
        ("rpc", "relative"),
        ("rpc", "/a/../b"),
        ("rpc", "/a/./b"),
        ("publication", "relative"),
        ("receipt", "/a/../b"),
        ("witness", "00"),
        ("witness", "nothex"),
        ("witness", "0000000000000000000000000000000000000000000000000000000000000000"),
        ("node_digest", "00"),
        ("node_digest", "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz"),
        ("epoch_floor", "0"),
        ("epoch_floor", "-1"),
        ("epoch_floor", "65536"),
    ] {
        bad_configs.push(replacing(field, value));
    }
    for extra in [
        "unknown=value",
        "=value",
        "positional",
        "$dom",
        "netdir",
        "crl=/tmp/crl",
        "required_groups=cpu_access",
        "factotum_rpc=/mnt/factotum/rpc",
        "root=/",
        "node=peer",
        "mask=0x1",
        "masks=1",
        "groups_mask=1",
        "proto=mesh_id_v2",
        "key=secret",
        "keyspec=profile=rexec",
        "addr=127.0.0.1!17009",
        "pub=11",
        "sign=11",
        "priv=11",
        "psk=11",
    ] {
        let mut argv = rexec_valid();
        argv.push(extra.into());
        bad_configs.push(argv);
    }
    for argv in bad_configs {
        assert!(RexecConfig::parse(&argv).is_err(), "bad config {argv:?}");
    }

    // Canonical full-width UID and epoch floor boundary.
    let mut max = rexec_valid();
    for arg in &mut max {
        if arg.starts_with("uid=") {
            *arg = format!("uid={}", u64::MAX);
        } else if arg.starts_with("epoch_floor=") {
            *arg = "epoch_floor=65535".into();
        }
    }
    let c = RexecConfig::parse(&max).unwrap();
    assert_eq!(c.uid, u64::MAX);
    assert_eq!(c.epoch_floor, 65535);
    assert_eq!(c.profile().unwrap().uid.get(), u64::MAX);

    // Valid dotted/hyphen domain labels remain canonical.
    for domain in ["lab.r9", "a-b.c-d", "single"] {
        let argv = replacing("dom", domain);
        assert_eq!(RexecConfig::parse(&argv).unwrap().domain, domain);
    }
}

#[test]
fn record_boundaries_and_malformed_records_reject() {
    // Exact 64 KiB record boundaries for one record and stream splitting.
    let max = vec![b'x'; wire::MAX];
    let mut buf = Vec::new();
    wire::put_one(&mut buf, wire::CMD, &max).unwrap();
    assert_eq!(buf.len(), 5 + wire::MAX);
    let mut cursor = Cursor::new(buf);
    assert_eq!(wire::get(&mut cursor).unwrap(), Some((wire::CMD, max.clone())));
    assert_eq!(wire::get(&mut cursor).unwrap(), None);

    let mut out = Vec::new();
    assert!(wire::put_one(&mut out, wire::CMD, &vec![0; wire::MAX + 1]).is_err());
    assert!(out.is_empty());
    assert!(wire::put_one(&mut out, 0, b"bad kind").is_err());
    assert!(wire::put_one(&mut out, 7, b"bad kind").is_err());

    let stream = vec![b'a'; wire::MAX * 2 + 1];
    let mut records = Vec::new();
    wire::put(&mut records, wire::STDOUT, &stream).unwrap();
    let mut cursor = Cursor::new(records);
    let mut seen = Vec::new();
    while let Some((kind, body)) = wire::get(&mut cursor).unwrap() {
        assert_eq!(kind, wire::STDOUT);
        assert!(body.len() <= wire::MAX);
        seen.push(body.len());
    }
    assert_eq!(seen, vec![wire::MAX, wire::MAX, 1]);

    let mut empty = Vec::new();
    wire::put(&mut empty, wire::STDIN, &[]).unwrap();
    assert_eq!(empty.len(), 5);
    assert_eq!(wire::get(&mut Cursor::new(empty.clone())).unwrap(), Some((wire::STDIN, vec![])));
    wire::put_one(&mut empty, wire::STDIN, b"abc").unwrap();
    let mut cursor = Cursor::new(empty);
    let _ = wire::get(&mut cursor).unwrap();
    assert_eq!(cursor.position(), 5);

    // Oversize declared length is rejected after the 5-byte header without
    // allocating or consuming the body.
    let mut oversize = vec![wire::STDOUT];
    oversize.extend_from_slice(&((wire::MAX + 1) as u32).to_le_bytes());
    let mut cursor = Cursor::new(oversize);
    let err = wire::get(&mut cursor).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(cursor.position(), 5);

    // Invalid kind, truncated header, and truncated body are errors.
    let invalid_kind = vec![9u8, 0, 0, 0, 0];
    assert!(wire::get(&mut Cursor::new(invalid_kind.clone())).is_err());
    let invalid_zero = vec![0u8, 0, 0, 0, 0];
    assert!(wire::get(&mut Cursor::new(invalid_zero)).is_err());
    assert!(wire::get(&mut Cursor::new(vec![wire::STDOUT, 0])).is_err());
    let mut truncated_body = vec![wire::STDOUT];
    truncated_body.extend_from_slice(&10u32.to_le_bytes());
    truncated_body.extend_from_slice(b"short");
    assert!(wire::get(&mut Cursor::new(truncated_body)).is_err());

    // EXIT must carry exactly four bytes (the client/server check body length).
    for status in [0i32, 1, -1, i32::MIN, i32::MAX] {
        let mut body = Vec::new();
        wire::put_one(&mut body, wire::EXIT, &status.to_le_bytes()).unwrap();
        let (kind, data) = wire::get(&mut Cursor::new(body)).unwrap().unwrap();
        assert_eq!(kind, wire::EXIT);
        assert_eq!(data.len(), 4);
        assert_eq!(i32::from_le_bytes(data.try_into().unwrap()), status);
    }

    // `wire::In` accepts STDIN records until an empty STDIN_EOF; malformed
    // STDIN_EOF, wrong kinds, and unfinished streams are errors/EOF.
    let mut input = Vec::new();
    wire::put_one(&mut input, wire::STDIN, b"hello ").unwrap();
    wire::put_one(&mut input, wire::STDIN, b"world").unwrap();
    wire::put_one(&mut input, wire::STDIN_EOF, b"").unwrap();
    let mut stdin =
        wire::In { r: Cursor::new(input), buf: Vec::new(), at: 0, done: false };
    let mut got = String::new();
    stdin.read_to_string(&mut got).unwrap();
    assert_eq!(got, "hello world");
    assert_eq!(stdin.read(&mut [0u8; 4]).unwrap(), 0);

    let mut malformed_eof = Vec::new();
    wire::put_one(&mut malformed_eof, wire::STDIN_EOF, b"x").unwrap();
    let mut stdin =
        wire::In { r: Cursor::new(malformed_eof), buf: Vec::new(), at: 0, done: false };
    assert!(stdin.read(&mut [0u8; 4]).is_err());

    let mut wrong_kind = Vec::new();
    wire::put_one(&mut wrong_kind, wire::STDOUT, b"x").unwrap();
    let mut stdin =
        wire::In { r: Cursor::new(wrong_kind), buf: Vec::new(), at: 0, done: false };
    assert!(stdin.read(&mut [0u8; 4]).is_err());

    // STDIN after STDIN_EOF is rejected when the input is observed again.
    let mut trailing = Vec::new();
    wire::put_one(&mut trailing, wire::STDIN, b"a").unwrap();
    wire::put_one(&mut trailing, wire::STDIN_EOF, b"").unwrap();
    wire::put_one(&mut trailing, wire::STDIN, b"late").unwrap();
    let mut stdin = wire::In { r: Cursor::new(trailing), buf: Vec::new(), at: 0, done: false };
    let mut first = [0u8; 4];
    assert_eq!(stdin.read(&mut first).unwrap(), 1);
    assert_eq!(&first[..1], b"a");
    let err = stdin.read(&mut first).unwrap_err();
    assert!(err.to_string().contains("after stdin eof"), "{err}");

    let mut stdin = wire::In { r: Cursor::new(Vec::new()), buf: Vec::new(), at: 0, done: false };
    assert_eq!(stdin.read(&mut [0u8; 4]).unwrap(), 0);
}

#[test]
fn stdin_stdout_stderr_separation_exit_status_and_half_close() {
    let shared: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
    let mut out = wire::Out { w: Arc::clone(&shared), kind: wire::STDOUT };
    let mut err = wire::Out { w: Arc::clone(&shared), kind: wire::STDERR };
    out.write_all(b"out-1").unwrap();
    err.write_all(b"err-1").unwrap();
    out.write_all(&vec![b'o'; wire::MAX]).unwrap();
    err.write_all(&vec![b'e'; wire::MAX + 1]).unwrap();
    assert_eq!(out.write(b"").unwrap(), 0);
    out.flush().unwrap();
    err.flush().unwrap();
    let records = shared.lock().unwrap().clone();
    let mut cursor = Cursor::new(records);
    let mut kinds = Vec::new();
    let mut bodies = Vec::new();
    while let Some((kind, body)) = wire::get(&mut cursor).unwrap() {
        kinds.push(kind);
        bodies.push(body.len());
    }
    assert_eq!(kinds, vec![wire::STDOUT, wire::STDERR, wire::STDOUT, wire::STDERR, wire::STDERR]);
    assert_eq!(bodies, vec![5, 5, wire::MAX, wire::MAX, 1]);

    // Broken output writer fails instead of succeeding.
    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut broken = wire::Out { w: Arc::new(Mutex::new(Broken)), kind: wire::STDOUT };
    assert!(broken.write_all(b"data").is_err());

    // Stdin half-close delivers all earlier STDIN data then EOF, independent of
    // stdout/stderr records written on separate output kinds.
    let mut input = Vec::new();
    wire::put_one(&mut input, wire::STDIN, b"half").unwrap();
    wire::put_one(&mut input, wire::STDIN, b"-close").unwrap();
    wire::put_one(&mut input, wire::STDIN_EOF, b"").unwrap();
    let mut half =
        wire::In { r: Cursor::new(input), buf: Vec::new(), at: 0, done: false };
    let mut got = Vec::new();
    half.read_to_end(&mut got).unwrap();
    assert_eq!(got, b"half-close");
    assert!(half.done);
    assert_eq!(half.read(&mut [0u8; 4]).unwrap(), 0);
}

#[test]
fn dial_forms_and_wire_records_remain_canonical() {
    assert_eq!(dial_parts("tcp!h!1", 9), Ok(("h".into(), 1)));
    assert_eq!(dial_parts("tcp!h", 9), Ok(("h".into(), 9)));
    assert_eq!(dial_parts("h:2", 9), Ok(("h".into(), 2)));
    assert_eq!(dial_parts("h", 9), Ok(("h".into(), 9)));

    let mut buf = Vec::new();
    wire::put(&mut buf, wire::CMD, b"echo hi").unwrap();
    let mut cursor = Cursor::new(buf);
    assert_eq!(wire::get(&mut cursor).unwrap(), Some((wire::CMD, b"echo hi".to_vec())));
    assert_eq!(wire::get(&mut cursor).unwrap(), None);

    let ctl = "key proto=mesh_id role=server dom=lab.r9 !priv?\n";
    assert_eq!(server_domain(ctl).as_deref(), Some("lab.r9"));
    assert_eq!(server_domain("key proto=mesh_ca dom=lab.r9\n"), None);
    for bad in [
        "key proto=mesh_id role=server dom=$dom\n",
        "key proto=mesh_id role=server dom=a..b\n",
        "key proto=mesh_id role=server dom=.a\n",
        "key proto=mesh_id role=server dom=a.\n",
        "key proto=mesh_id role=server dom=-a\n",
    ] {
        assert_eq!(server_domain(bad), None, "{bad:?}");
    }
    assert_eq!(REXEXEC_PORT, 17009);
    assert_eq!(REXEC_ANAME, "rexec");
    assert_eq!(REXEC_GROUP, "cpu_access");
    assert_eq!(IMPORT_GROUP, "import");
}

#[test]
fn dial_port_connects_and_echoes() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let mut buf = [0u8; 3];
        s.read_exact(&mut buf).unwrap();
        s.write_all(&buf).unwrap();
    });
    let mut s = connect_port(&addr.to_string(), REXEXEC_PORT).unwrap();
    s.write_all(b"abc").unwrap();
    let mut out = [0u8; 3];
    s.read_exact(&mut out).unwrap();
    assert_eq!(&out, b"abc");
    server.join().unwrap();
}

#[test]
fn canonical_source_has_no_legacy_retirement_or_capuse_paths() {
    let source = include_str!("../exec.rs");
    assert!(!source.contains("RETIRED"));
    assert!(!source.contains("capuse"));
    assert!(!source.contains("mount_factotum"));
    assert!(!source.contains("r9mesh3"));
    assert!(!source.contains("dom=lab.r9"));
    assert!(
        !source.contains("LiveCrl") && !source.contains("revocation_guard"),
        "the profile-only client must rely on server-driven closure and not claim an independent CRL guard"
    );
}

#[test]
fn config_accessors_and_alias_parsers_are_canonical() {
    let rx = RxConfig::parse(&rx_valid(), "glenda").unwrap();
    assert_eq!(rx.user(), "glenda");
    let cfg = RexecConfig::parse(&rexec_valid()).unwrap();
    assert_eq!(cfg.dom(), "consumer.test");
    assert_eq!(parse_rx_config(&rx_valid(), "glenda").unwrap().claimed_user, "glenda");
    assert_eq!(parse_rexec_config(&rexec_valid()).unwrap(), cfg);
    assert_eq!(parse_rexec_args(&rexec_valid()).unwrap(), cfg);
    assert_eq!(parse_rexexec_config(&rexec_valid()).unwrap(), cfg);
    assert_eq!(parse_rexexec_args(&rexec_valid()).unwrap(), cfg);
}
