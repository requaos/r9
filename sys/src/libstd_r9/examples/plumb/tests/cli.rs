//! The `plumb` binary writing to a `-p` file: the bytes are the packed
//! messages, one per word, or the input as one.

use std::io::Write;
use std::process::{Command, Stdio};

use r9_plumb::{Plumbattr, Plumbmsg, pack, unpack};

fn plumbfile(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("r9-plumb-cli-{}-{name}", std::process::id()));
    std::fs::write(&path, b"").unwrap();
    path
}

#[test]
fn each_word_is_a_message() {
    let file = plumbfile("words");
    let status = Command::new(env!("CARGO_BIN_EXE_plumb"))
        .args(["-p", file.to_str().unwrap(), "-s", "me", "-d", "edit", "-w", "/w"])
        .args(["-a", "addr=12 note='a b'", "/lib/profile", "x.c"])
        .status()
        .unwrap();
    assert!(status.success());
    let mut m = Plumbmsg::text("me", "edit", "/w", b"/lib/profile");
    m.attr = vec![Plumbattr::new("addr", "12"), Plumbattr::new("note", "a b")];
    let mut want = pack(&m);
    m.data = b"x.c".to_vec();
    want.extend(pack(&m));
    assert_eq!(std::fs::read(&file).unwrap(), want);
    let _ = std::fs::remove_file(file);
}

#[test]
fn input_is_one_message_with_showdata() {
    let file = plumbfile("input");
    let mut child = Command::new(env!("CARGO_BIN_EXE_plumb"))
        .args(["-p", file.to_str().unwrap(), "-i", "-t", "image"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"\x89PNG\0data").unwrap();
    assert!(child.wait().unwrap().success());
    let m = unpack(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(m.r#type, b"image");
    assert_eq!(m.data, b"\x89PNG\0data");
    assert_eq!(m.lookup("action"), Some(&b"showdata"[..]));
    assert_eq!(m.src, b"plumb");
    let _ = std::fs::remove_file(file);
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

/// `tests/golden/cli.out` is Harvey's plumb.c, compiled for the host, run
/// over `cli.cases` by `plumber/tests/golden/oracle/cli.py`; this is that
/// runner for the Rust binary.
#[test]
fn the_command_line_is_harveys() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let cases = std::fs::read_to_string(dir.join("cli.cases")).unwrap();
    let want = std::fs::read_to_string(dir.join("cli.out")).unwrap();
    for (n, (case, want)) in cases.lines().zip(want.lines()).enumerate() {
        let (a, i) = case.split_once(' ').unwrap();
        let argv: Vec<String> = if a.is_empty() {
            Vec::new()
        } else {
            unhex(a).split(|&b| b == 0).map(|w| String::from_utf8(w.to_vec()).unwrap()).collect()
        };
        let input = if i == "-" { Vec::new() } else { unhex(i) };
        let file = plumbfile(&format!("golden{n}"));
        let mut child = Command::new(env!("CARGO_BIN_EXE_plumb"))
            .arg("-p")
            .arg(&file)
            .args(&argv)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let _ = child.stdin.take().unwrap().write_all(&input);
        let out = child.wait_with_output().unwrap();
        let written = std::fs::read(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let mut err = stderr.split('\n').next().unwrap_or("").to_string();
        if err.matches(':').count() >= 2 {
            err = err.split(':').take(2).collect::<Vec<_>>().join(":");
        }
        let got = format!(
            "exit={} out={} err={}",
            u8::from(!out.status.success()),
            hex(&written),
            hex(err.as_bytes())
        );
        assert_eq!(got, want, "case {}: {argv:?}", n + 1);
    }
    assert_eq!(cases.lines().count(), want.lines().count());
}

#[test]
fn usage_and_open_errors_fail() {
    let out = Command::new(env!("CARGO_BIN_EXE_plumb")).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("usage:  plumb"));
    let out = Command::new(env!("CARGO_BIN_EXE_plumb"))
        .args(["-p", "/nonexistent/dir/send", "x"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).starts_with("plumb: can't open plumb file: "));
}
