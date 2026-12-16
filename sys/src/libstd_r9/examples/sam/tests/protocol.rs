//! The host end of the terminal protocol against Harvey's: each case feeds
//! a recorded byte stream of terminal messages (with spare Tacks for the
//! host's flow control) to `sam -R`, decodes the host messages it writes,
//! and compares them with what Harvey's own sam wrote for the same stream.

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};

use sam::mesg::{Hmesg, inlong, inshort, invlong};

struct Case {
    name: String,
    files: Vec<(String, Vec<u8>)>,
    stream: Vec<u8>,
    out: String,
    stderr: String,
    after: Vec<(String, Vec<u8>)>,
}

fn parse(data: &[u8]) -> Vec<Case> {
    let mut cases: Vec<Case> = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let nl = data[i..].iter().position(|&c| c == b'\n').unwrap() + i;
        let head = String::from_utf8(data[i..nl].to_vec()).unwrap();
        i = nl + 1;
        if let Some(name) = head.strip_prefix("== ") {
            cases.push(Case {
                name: name.into(),
                files: vec![],
                stream: vec![],
                out: String::new(),
                stderr: String::new(),
                after: vec![],
            });
            continue;
        }
        let parts: Vec<&str> = head.splitn(4, ' ').collect();
        let n: usize = parts[3].parse().unwrap();
        let body = data[i..i + n].to_vec();
        i += n + 1;
        let c = cases.last_mut().unwrap();
        match parts[1] {
            "file" => c.files.push((parts[2].into(), body)),
            "stream" => c.stream = hex(&String::from_utf8(body).unwrap()),
            "out" => c.out = String::from_utf8(body).unwrap(),
            "stderr" => c.stderr = String::from_utf8(body).unwrap(),
            "after" => c.after.push((parts[2].into(), body)),
            k => panic!("bad section {k}"),
        }
    }
    cases
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

/// Python's `repr(bytes)`, which the recording used.
fn pyrepr(b: &[u8]) -> String {
    let dq = b.contains(&b'\'') && !b.contains(&b'"');
    let q = if dq { '"' } else { '\'' };
    let mut s = format!("b{q}");
    for &c in b {
        match c {
            b'\\' => s.push_str("\\\\"),
            b'\'' if !dq => s.push_str("\\'"),
            b'\t' => s.push_str("\\t"),
            b'\n' => s.push_str("\\n"),
            b'\r' => s.push_str("\\r"),
            0x20..=0x7e => s.push(c as char),
            _ => s.push_str(&format!("\\x{c:02x}")),
        }
    }
    s.push(q);
    s
}

/// Decode host messages as the recording did.
pub fn decode(b: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 <= b.len() {
        let t = b[i];
        let n = b[i + 1] as usize | (b[i + 2] as usize) << 8;
        let d = &b[i + 3..(i + 3 + n).min(b.len())];
        i += 3 + n;
        let Some(h) = Hmesg::from_u8(t) else {
            out.push(format!("?{t} {}", pyrepr(d)));
            continue;
        };
        let name = h.name();
        let s = |k| inshort(d, k);
        let l = |k| inlong(d, k);
        use Hmesg::*;
        out.push(match h {
            Hcurrent | Hnewname | Hcheck0 | Hcheck | Hunlockfile | Hclean | Hdirty | Hdelname
            | Hclose | Hversion => {
                format!("{name} {}", s(0))
            }
            Hsetsnarf | Hplumb => {
                let k = s(0) as usize;
                let raw = &b[i..(i + k).min(b.len())];
                i += k;
                format!("{name} {k} {}", pyrepr(raw))
            }
            Hgrow | Hcut | Hsetdot => format!("{name} {} {} {}", s(0), l(2), l(6)),
            Horigin | Hmoveto => format!("{name} {} {}", s(0), l(2)),
            Hdata => format!("{name} {} {} {}", s(0), l(2), pyrepr(&d[6..])),
            Hgrowdata => format!("{name} {} {} {} {}", s(0), l(2), l(6), pyrepr(&d[10..])),
            Hmovname => format!("{name} {} {}", s(0), pyrepr(&d[2..])),
            Hbindname => format!("{name} {} {}", s(0), invlong(d, 2) as u64),
            Hsetpat => format!("{name} {}", pyrepr(d)),
            Hsnarflen => format!("{name} {}", l(0)),
            _ => format!("{name} {}", pyrepr(d)),
        });
    }
    out
}

#[test]
fn host_protocol_matches_harvey() {
    let cases = parse(include_bytes!("harvey-proto.golden"));
    assert!(cases.len() >= 19);
    let mut failed = Vec::new();
    for c in &cases {
        let d = std::env::temp_dir().join(format!("samproto-{}-{}", c.name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        for (n, t) in &c.files {
            fs::write(d.join(n), t).unwrap();
        }
        let mut child = Command::new(env!("CARGO_BIN_EXE_sam"))
            .arg("-R")
            .args(c.files.iter().map(|(n, _)| n))
            .current_dir(&d)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(&c.stream).unwrap();
        let o = child.wait_with_output().unwrap();
        let mut got = decode(&o.stdout);
        if c.name == "plumb" {
            // The recording's libplumb was a stub that packed nothing.
            let plumb: Vec<String> =
                got.iter().filter(|l| l.starts_with("Hplumb")).cloned().collect();
            assert_eq!(plumb.len(), 1, "{got:?}");
            assert!(plumb[0].contains("b'sam\\n\\n"), "{}", plumb[0]);
            assert!(plumb[0].contains("text\\nclick=2\\n5\\nhello"), "{}", plumb[0]);
            got.retain(|l| !l.starts_with("Hplumb"));
        }
        let got: String = got.iter().map(|l| format!("{l}\n")).collect();
        let stderr = String::from_utf8_lossy(&o.stderr).into_owned();
        let mut after: Vec<(String, Vec<u8>)> = fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), fs::read(e.path()).unwrap()))
            .collect();
        after.sort();
        if got != c.out || stderr != c.stderr || after != c.after {
            failed.push(format!(
                "{}:\nwant\n{}\ngot\n{}\nstderr {:?} vs {:?}",
                c.name, c.out, got, c.stderr, stderr
            ));
        }
        let _ = fs::remove_dir_all(&d);
    }
    assert!(failed.is_empty(), "{}", failed.join("\n"));
}
