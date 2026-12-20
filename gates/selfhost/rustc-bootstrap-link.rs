//! r9 linker shim: copy long-named linker inputs to short temp names so
//! APEX's stat buffer can fstat them, then exec the real linker.
#![forbid(unsafe_code)]
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Copier {
    dir: Option<PathBuf>,
    next: usize,
}

impl Copier {
    fn new() -> Copier {
        Copier { dir: None, next: 0 }
    }

    fn temp_path(&mut self, prefix: &str) -> Result<PathBuf, String> {
        if self.dir.is_none() {
            let dir = PathBuf::from(format!("/tmp/r9l{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).map_err(|e| format!("link shim: mkdir: {e}"))?;
            self.dir = Some(dir);
        }
        let idx = self.next;
        self.next += 1;
        Ok(self.dir.as_ref().unwrap().join(format!("{prefix}{idx}")))
    }

    fn copy_if_long(&mut self, arg: &str) -> Result<Option<String>, String> {
        if arg.starts_with('-') || arg.starts_with('@') {
            return Ok(None);
        }
        let src = Path::new(arg);
        let long = src
            .file_name()
            .and_then(|n| n.to_str())
            .map_or(false, |n| n.len() >= 40);
        if !long || !fs::metadata(src).map(|m| m.is_file()).unwrap_or(false) {
            return Ok(None);
        }
        let dst = self.temp_path("f")?;
        fs::copy(src, &dst).map_err(|e| format!("link shim: copy {}: {e}", src.display()))?;
        Ok(Some(dst.to_string_lossy().into_owned()))
    }

    fn rewrite(&mut self, args: &[String]) -> Result<Vec<String>, String> {
        let mut out = Vec::with_capacity(args.len());
        let mut skip_next = false;
        for arg in args {
            if skip_next {
                out.push(arg.clone());
                skip_next = false;
                continue;
            }
            if matches!(arg.as_str(), "-o" | "--output" | "-Map" | "--print-map" | "--why-extract") {
                out.push(arg.clone());
                skip_next = true;
                continue;
            }
            if let Some(path) = arg.strip_prefix('@') {
                if let Ok(text) = fs::read_to_string(path) {
                    let lines: Vec<String> = text.lines().map(|l| l.to_string()).collect();
                    let rewritten = self.rewrite(&lines)?;
                    let rsp = self.temp_path("a")?;
                    fs::write(&rsp, rewritten.join("\n") + "\n")
                        .map_err(|e| format!("link shim: write response: {e}"))?;
                    out.push(format!("@{}", rsp.display()));
                    continue;
                }
            }
            match self.copy_if_long(arg)? {
                Some(short) => out.push(short),
                None => out.push(arg.clone()),
            }
        }
        Ok(out)
    }

    fn cleanup(&mut self) {
        if let Some(dir) = self.dir.take() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn main() {
    let raw: Vec<String> = env::args().skip(1).collect();
    if raw.is_empty() {
        eprintln!("link shim: missing real linker");
        std::process::exit(2);
    }
    let real = &raw[0];
    let mut copier = Copier::new();
    let args = match copier.rewrite(&raw[1..]) {
        Ok(a) => a,
        Err(e) => {
            copier.cleanup();
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    let status = Command::new(real).args(&args).status();
    copier.cleanup();
    match status {
        Ok(s) => std::process::exit(s.code().unwrap_or(1)),
        Err(e) => {
            eprintln!("link shim: exec {real}: {e}");
            std::process::exit(2);
        }
    }
}
