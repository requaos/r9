//! Cargo fingerprint-prep mitigator for r9: prepass-logs output paths, then
//! creates empty outputs, dep-info, fingerprint and fingerprint.json files.
#![forbid(unsafe_code)]
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Write};
#[cfg(target_os = "r9")]
use std::os::r9::fs::{OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn strip_ansi(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(n) = chars.next() {
                    if n.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

fn extract_paths(line: &str) -> Vec<String> {
    let pat = "path: \"";
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(i) = rest.find(pat) {
        let tail = &rest[i + pat.len()..];
        if let Some(j) = tail.find('"') {
            out.push(tail[..j].to_string());
            rest = &tail[j + 1..];
        } else {
            break;
        }
    }
    out
}

fn split_hash(s: &str) -> Option<(&str, &str)> {
    let idx = s.rfind('-')?;
    let (head, tail) = s.split_at(idx);
    let hash = &tail[1..];
    if hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
        Some((head, hash))
    } else {
        None
    }
}

struct Prep {
    dirs: HashSet<PathBuf>,
    touched: usize,
    errors: Vec<String>,
}

impl Prep {
    fn new() -> Prep {
        Prep { dirs: HashSet::new(), touched: 0, errors: Vec::new() }
    }

    fn note(&mut self, what: &str, p: &Path, e: &std::io::Error) {
        if self.errors.len() < 12 {
            self.errors.push(format!("{what} {}: {e}", p.display()));
        }
    }

    fn dir(&mut self, p: &Path) {
        if !self.dirs.insert(p.to_path_buf()) {
            return;
        }
        if let Err(e) = fs::create_dir_all(p) {
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                self.note("dir", p, &e);
            }
        }
    }

    fn touch(&mut self, p: &Path) {
        if let Some(parent) = p.parent() {
            self.dir(parent);
        }
        let executable = match p.extension().and_then(|e| e.to_str()) {
            Some("r9pm") | None => true,
            _ => false,
        };
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(any(target_os = "r9", unix))]
        if executable {
            opts.mode(0o755);
        }
        match opts.open(p) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(b"") {
                    self.note("write", p, &e);
                }
                #[cfg(any(target_os = "r9", unix))]
                if executable {
                    let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o755));
                }
                self.touched += 1;
            }
            Err(e) => self.note("open", p, &e),
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("precreate: usage: precreate <crate-pkg.map> <cargo-bin>");
        std::process::exit(2);
    }
    let map_path = &args[0];
    let cargo = &args[1];
    let mut targets: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
    if let Ok(text) = fs::read_to_string(map_path) {
        for line in text.lines() {
            let parts: Vec<&str> = line.split('\t').collect();
            if parts.len() == 4 {
                targets.entry(parts[0].to_string()).or_default().push((
                    parts[1].to_string(),
                    parts[2].to_string(),
                    parts[3].to_string(),
                ));
            }
        }
    }
    let mut cmd = Command::new(cargo);
    cmd.args([
        "-Zhost-config",
        "-Ztarget-applies-to-host",
        "build",
        "--offline",
        "--locked",
        "--jobs",
        "1",
        "--manifest-path",
        "compiler/rustc/Cargo.toml",
        "--features",
        "llvm",
    ]);
    cmd.env(
        "CARGO_LOG",
        "cargo::core::compiler::build_runner::compilation_files=debug,cargo::core::compiler::fingerprint=debug",
    );
    cmd.stdout(Stdio::null());
    cmd.stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("precreate: spawn cargo failed: {e}");
            std::process::exit(1);
        }
    };
    let stderr = match child.stderr.take() {
        Some(s) => s,
        None => {
            eprintln!("precreate: no stderr pipe");
            std::process::exit(1);
        }
    };
    let reader = BufReader::new(stderr);
    let mut paths: HashSet<String> = HashSet::new();
    let mut saw_fp = false;
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let clean = strip_ansi(&line);
        if clean.contains("Target filenames:") {
            for p in extract_paths(&clean) {
                paths.insert(p);
            }
        }
        if clean.contains("fingerprint at:") {
            saw_fp = true;
            break;
        }
    }
    let kill_res = child.kill();
    let wait_res = child.wait();
    if let Err(e) = kill_res {
        eprintln!("precreate: kill cargo: {e}");
    }
    let _ = wait_res;
    eprintln!(
        "precreate: saw_fp={saw_fp} output_paths={}",
        paths.len()
    );
    if !saw_fp || paths.is_empty() {
        eprintln!("precreate: prepass did not reach fingerprint phase");
        std::process::exit(1);
    }
    let mut fp_files: HashSet<PathBuf> = HashSet::new();
    let mut prep = Prep::new();
    for pstr in &paths {
        let p = Path::new(pstr);
        let name = match p.file_name().and_then(|n| n.to_str()) {
            Some(n) => n,
            None => continue,
        };
        prep.touch(p);
        if pstr.contains("/build/") {
            if let Some(parent) = p.parent() {
                if let Some(dirname) = parent.file_name().and_then(|n| n.to_str()) {
                    if let Some((pkg, hash)) = split_hash(dirname) {
                        if let Some(debug_dir) = parent.parent().and_then(|a| a.parent()) {
                            let fpdir = debug_dir.join(".fingerprint").join(format!("{pkg}-{hash}"));
                            fp_files.insert(fpdir.join("build-script-build-script-build"));
                        }
                    }
                }
            }
            continue;
        }
        let has_ext = name.contains('.');
        if name.starts_with("lib") && has_ext {
            let stem = match name.rfind('.') {
                Some(i) => &name[..i],
                None => continue,
            };
            let body = &stem[3..];
            if let Some((crate_name, hash)) = split_hash(body) {
                if let Some(parent) = p.parent() {
                    if let Some(debug_dir) = parent.parent() {
                        if let Some(entries) = targets.get(crate_name) {
                            for (pkg, target_name, kind) in entries {
                                if kind == "lib" {
                                    let fpdir = debug_dir
                                        .join(".fingerprint")
                                        .join(format!("{pkg}-{hash}"));
                                    fp_files.insert(fpdir.join(format!("lib-{target_name}")));
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some((crate_name, hash)) = split_hash(name) {
            if let Some(parent) = p.parent() {
                if let Some(debug_dir) = parent.parent() {
                    if let Some(entries) = targets.get(crate_name) {
                        for (pkg, target_name, kind) in entries {
                            if kind == "bin" {
                                let fpdir = debug_dir
                                    .join(".fingerprint")
                                    .join(format!("{pkg}-{hash}"));
                                fp_files.insert(fpdir.join(format!("bin-{target_name}")));
                            }
                        }
                    }
                }
            }
        }
    }
    let mut made_fp = 0usize;
    for fp in &fp_files {
        prep.touch(fp);
        let mut js = fp.as_os_str().to_os_string();
        js.push(".json");
        prep.touch(Path::new(&js));
        if let (Some(parent), Some(name)) = (fp.parent(), fp.file_name().and_then(|n| n.to_str())) {
            prep.touch(&parent.join(format!("dep-{name}")));
        }
        made_fp += 1;
    }
    for e in prep.errors.iter().take(12) {
        eprintln!("precreate: error {e}");
    }
    eprintln!(
        "precreate: outputs={} fingerprint_units={} files={} errors={}",
        paths.len(),
        made_fp,
        prep.touched,
        prep.errors.len()
    );
}
