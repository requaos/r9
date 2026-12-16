//! `sam -d` transcripts recorded from Harvey's own sam (compiled on the host
//! against a libc shim, with `/bin/sh` as its shell).  Each case writes its
//! files to a fresh directory, runs `sam -d files < script` with stdout and
//! stderr on one pipe, and checks the transcript and the files left behind.

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

struct Case {
    name: String,
    files: Vec<(String, Vec<u8>)>,
    script: Vec<u8>,
    out: Vec<u8>,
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
                script: vec![],
                out: vec![],
                after: vec![],
            });
            continue;
        }
        let parts: Vec<&str> = head.splitn(4, ' ').collect();
        assert_eq!(parts[0], "@@", "bad golden line {head}");
        let n: usize = parts[3].parse().unwrap();
        let body = data[i..i + n].to_vec();
        i += n + 1;
        let c = cases.last_mut().unwrap();
        match parts[1] {
            "file" => c.files.push((parts[2].into(), body)),
            "script" => c.script = body,
            "out" => c.out = body,
            "after" => c.after.push((parts[2].into(), body)),
            k => panic!("bad section {k}"),
        }
    }
    cases
}

fn tempdir(label: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "samgold-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn harvey_d_transcripts() {
    let cases = parse(include_bytes!("harvey-d.golden"));
    assert!(cases.len() > 100);
    let mut failed = Vec::new();
    for c in &cases {
        let d = tempdir(&c.name);
        let mut names = Vec::new();
        for (n, t) in &c.files {
            fs::write(d.join(n), t).unwrap();
            names.push(n.clone());
        }
        let merged = merge(&d, &names, &c.script);
        let dir = d.to_string_lossy().into_owned();
        let out = String::from_utf8_lossy(&merged).replace(&dir, "$D");
        let want = String::from_utf8_lossy(&c.out).into_owned();
        let mut after: Vec<(String, Vec<u8>)> = fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().to_string_lossy().into_owned(), fs::read(e.path()).unwrap()))
            .collect();
        after.sort();
        let want_after: Vec<(String, String)> = c
            .after
            .iter()
            .map(|(n, t)| (n.clone(), String::from_utf8_lossy(t).into_owned()))
            .collect();
        let got_after: Vec<(String, String)> = after
            .iter()
            .map(|(n, t)| (n.clone(), String::from_utf8_lossy(t).into_owned()))
            .collect();
        if out != want || got_after != want_after {
            failed.push(format!(
                "{}:\n want {want:?}\n got  {out:?}\n files {want_after:?}\n vs    {got_after:?}",
                c.name
            ));
        }
        let _ = fs::remove_dir_all(&d);
    }
    assert!(
        failed.is_empty(),
        "{} of {} cases differ:\n{}",
        failed.len(),
        cases.len(),
        failed.join("\n")
    );
}

/// Run `sam -d` in `d` with stderr on stdout's pipe, as the recording was.
fn merge(d: &PathBuf, names: &[String], script: &[u8]) -> Vec<u8> {
    let (reader, writer) = std::io::pipe().unwrap();
    let w2 = writer.try_clone().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_sam"))
        .arg("-d")
        .args(names)
        .current_dir(d)
        .stdin(Stdio::piped())
        .stdout(writer)
        .stderr(w2)
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(script).unwrap();
    let mut reader = reader;
    let mut out = Vec::new();
    std::io::Read::read_to_end(&mut reader, &mut out).unwrap();
    child.wait().unwrap();
    out
}
