//! Golden cases against Harvey's own C: `tests/golden/*.out` are the
//! answers of libplumb's mesg.c, libregexp and the plumber's rules.c and
//! match.c compiled for the host (`tests/golden/oracle/regen.sh` builds
//! the oracle and writes the cases and answers). Each test here prints the
//! same lines from the Rust and compares.

use std::path::{Path, PathBuf};

use crate::Rules;
use crate::regexp::Reprog;
use r9_plumb::{Plumbattr, Plumbmsg, pack, packattr, unpack, unpackattr, unpackpartial};

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden")
}

fn cstr(s: &[u8]) -> &[u8] {
    match s.iter().position(|&b| b == 0) {
        Some(n) => &s[..n],
        None => s,
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|c| format!("{c:02x}")).collect()
}

fn chex(b: &[u8]) -> String {
    hex(cstr(b))
}

/// The driver's `unhex`: pairs up to a blank, a newline or the end.
fn unhex(s: &str) -> Vec<u8> {
    let s = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < s.len() && s[i] != b' ' && s[i] != b'\n' {
        let v = |c: u8| match c {
            b'0'..=b'9' => c - b'0',
            b'a'..=b'f' => c - b'a' + 10,
            _ => 0,
        };
        out.push(v(s[i]) << 4 | v(s[i + 1]));
        i += 2;
    }
    out
}

fn pattrs(attr: &[Plumbattr]) -> String {
    let parts: Vec<String> =
        attr.iter().map(|a| format!("{}:{}", chex(&a.name), chex(&a.value))).collect();
    format!("[{}]", parts.join(","))
}

fn pmsg(m: &Plumbmsg) -> String {
    format!(
        "src={} dst={} wdir={} type={} attr={} data={} pack={}",
        chex(&m.src),
        chex(&m.dst),
        chex(&m.wdir),
        chex(&m.r#type),
        pattrs(&m.attr),
        hex(&m.data),
        hex(&pack(m))
    )
}

fn cases(name: &str) -> Vec<String> {
    let text = std::fs::read_to_string(golden().join(name)).unwrap();
    text.lines().map(str::to_string).collect()
}

fn compare(name: &str, got: &str) {
    let want = std::fs::read_to_string(golden().join(name)).unwrap();
    for (n, (g, w)) in got.lines().zip(want.lines()).enumerate() {
        assert_eq!(g, w, "{name}: line {}", n + 1);
    }
    assert_eq!(got.lines().count(), want.lines().count(), "{name}: line count");
}

#[test]
fn messages_unpack_and_pack_as_libplumb() {
    let mut out = String::new();
    for line in cases("mesg.cases") {
        match unpackpartial(&unhex(&line)) {
            (Some(m), _) => out.push_str(&format!("msg {}\n", pmsg(&m))),
            (None, more) => out.push_str(&format!("none more={more}\n")),
        }
    }
    compare("mesg.out", &out);
}

#[test]
fn attributes_unpack_and_pack_as_libplumb() {
    let mut out = String::new();
    for line in cases("attr.cases") {
        let attr = unpackattr(&unhex(&line));
        out.push_str(&format!("attr {} pack={}\n", pattrs(&attr), chex(&packattr(&attr))));
    }
    compare("attr.out", &out);
}

#[test]
fn expressions_compile_and_match_as_libregexp() {
    let mut out = String::new();
    for line in cases("regexp.cases") {
        let mut words = line.split(' ');
        let pat = unhex(words.next().unwrap());
        let text = unhex(words.next().unwrap_or(""));
        let bol: usize = words.next().unwrap().parse().unwrap();
        let prog = match Reprog::compile_bytes(&pat) {
            Ok(prog) => prog,
            Err(msg) => {
                out.push_str(&format!("err {}\n", hex(msg.as_bytes())));
                continue;
            }
        };
        let Some(rs) = prog.exec(&text, bol, 10) else {
            out.push_str("nomatch\n");
            continue;
        };
        out.push_str("match");
        for m in &rs {
            out.push_str(&match (m.sp, m.ep) {
                (None, _) => " -".to_string(),
                (Some(sp), None) => format!(" {sp},-"),
                (Some(sp), Some(ep)) => format!(" {sp},{ep}"),
            });
        }
        out.push('\n');
    }
    compare("regexp.out", &out);
}

fn rulesmode(dir: &Path, file: &str, case: &str) -> String {
    let mut out = String::new();
    let Ok(data) = std::fs::read(dir.join(file)) else { return "noopen\n".into() };
    let mut rules = Rules::new();
    rules.cwd = Some(dir.to_path_buf());
    if let Err(err) = rules.readrules(file, data) {
        out.push_str(&format!(
            "{}{}\nparseerror {}\n",
            err.stack,
            err.msg,
            hex(err.msg.as_bytes())
        ));
        return out;
    }
    rules.makeports();
    out.push_str(&format!("rules {}\n", chex(&rules.printrules())));
    for line in cases(case) {
        let Some(mut m) = unpack(&unhex(&line)) else {
            out.push_str("badmsg\n");
            continue;
        };
        let mut found = None;
        for (i, rs) in rules.rules.iter().enumerate() {
            if let Some(e) = rules.matchruleset(&mut m, rs) {
                found = Some((i, e));
                break;
            }
        }
        let Some((i, mut e)) = found else {
            out.push_str(&format!("nomatch {}\n", pmsg(&m)));
            continue;
        };
        out.push_str(&format!("match {i} {}\n", pmsg(&m)));
        let (err, argv) = match rules.startup(Some(&rules.rules[i]), &m, Some(&mut e)) {
            Ok(argv) => (String::new(), argv),
            Err(err) => (hex(err.as_bytes()), Vec::new()),
        };
        let argv: Vec<String> = argv.iter().map(|a| chex(a)).collect();
        out.push_str(&format!(
            "start err={err} hold={} argv=[{}]\n",
            u8::from(e.holdforclient),
            argv.join(",")
        ));
    }
    out
}

fn writemode(dir: &Path, case: &str) -> String {
    let mut out = String::new();
    let mut rules = Rules::new();
    rules.cwd = Some(dir.to_path_buf());
    for line in cases(case) {
        let err = match line.as_str() {
            "-" => rules.writerules(None),
            "T" => {
                let err = rules.writerules(None);
                rules.rules.clear();
                err
            }
            chunk => rules.writerules(Some(&unhex(chunk))),
        };
        let ports: Vec<String> = rules.ports.iter().map(|p| chex(p)).collect();
        out.push_str(&format!(
            "write err={} ports={}\n",
            hex(err.unwrap_or_default().as_bytes()),
            ports.join(",")
        ));
        out.push_str(&format!("rules {}\n", chex(&rules.printrules())));
    }
    out
}

/// Harvey's own rules (`/usr/glenda/lib/plumbing` including `basic` and
/// `fileaddr`, from the staged fixtures), the extra verbs, an include's
/// parse error, and writes to `rules`; relative names are looked up where
/// the oracle ran.
#[test]
fn rules_parse_match_and_rewrite_as_the_plumber() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../../xtask/fixtures/root/sys/lib/plumb")
        .canonicalize()
        .unwrap();
    let got = rulesmode(&fixtures, "../../../usr/glenda/lib/plumbing", "basic.cases");
    compare("basic.out", &got);
    compare("extra.out", &rulesmode(&golden(), "extra.rules", "extra.cases"));
    compare("bad.out", &rulesmode(&golden(), "bad.rules", "extra.cases"));
    compare("write.out", &writemode(&golden(), "write.cases"));
}
