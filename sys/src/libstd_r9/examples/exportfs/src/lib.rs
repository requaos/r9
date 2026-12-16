//! `exportfs` — Harvey's exportfs(4) in Rust: a 9P server for a subtree
//! of its own name space, on the conversation at fd 0.
//!
//! r9's network exports are the kernel's 9P2000.aead responder
//! (`port/src/exportfs.rs`); this one has no network or identity role of
//! its own.  It serves a pipe (srv -e, srvfs), a posted service (-S), or a
//! channel that is already authenticated and sealed — cpusrv's, where the
//! cpu client runs `exportfs -m msize` for `/mnt/term`.  So `-a`, `-A`,
//! `-B` and `-e`, and an `impo` preamble asking for aan or ssl, are
//! refused.

#![deny(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod pattern;
pub mod srv;
pub mod sys;

#[cfg(target_os = "r9")]
#[allow(unsafe_code, dead_code, unknown_lints, clippy::all)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

use std::io::{Read, Write};

use r9_cmdlib::ArgParser;

use crate::pattern::Patterns;
use crate::srv::{Config, Srv};

pub const USAGE: &str = "usage: exportfs [-dnsR] [-f dbgfile] [-m msize] [-r root] \
                         [-S srvfile] [-P exclusion-file]";

/// `16*1024+IOHDRSZ`, the msize when neither `-m` nor the fd says one.
pub const DEFAULT_MSIZE: u32 = 16 * 1024 + r9_9p::IO_HDR_SZ as u32;

/// The command line.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Opts {
    pub dbg: bool,
    pub dbfile: Option<String>,
    pub msize: u32,
    pub srv: Option<String>,
    pub srvfdfile: Option<String>,
    pub patternfile: Option<String>,
    pub readonly: bool,
}

/// Why a flag is not this exportfs's.
fn refused(flag: char) -> String {
    let why = match flag {
        'a' => "authentication is the mesh's (factotum, 9P2000.aead); serve an authenticated channel instead",
        'A' | 'B' => "exportfs makes no network connections; network exports are the kernel's 9P2000.aead",
        'e' | 'k' | 'N' => "no authentication, so no encryption, key or namespace to set",
        _ => "unknown flag",
    };
    format!("-{flag}: {why}")
}

/// `strtoul(s, nil, 0)`.
fn strtoul(s: &str) -> Option<u32> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else if s.len() > 1 && s.starts_with('0') {
        u32::from_str_radix(&s[1..], 8).ok()
    } else {
        s.parse().ok()
    }
}

pub fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts::default();
    let mut p = ArgParser::new(args);
    let usage = |_| USAGE.to_string();
    while let Some(flag) = p.next_flag() {
        match flag {
            'd' => o.dbg = true,
            'f' => o.dbfile = Some(p.earg().map_err(usage)?.into()),
            'm' => o.msize = strtoul(p.earg().map_err(usage)?).ok_or(USAGE)?,
            'n' | 'F' => {}
            'r' => o.srv = Some(p.earg().map_err(usage)?.into()),
            's' => o.srv = Some("/".into()),
            'P' => o.patternfile = Some(p.earg().map_err(usage)?.into()),
            'R' => o.readonly = true,
            'S' => {
                if o.srvfdfile.is_some() {
                    return Err(USAGE.into());
                }
                o.srvfdfile = Some(p.earg().map_err(usage)?.into());
            }
            'a' | 'A' | 'B' | 'e' | 'k' | 'N' => return Err(refused(flag)),
            _ => return Err(USAGE.into()),
        }
    }
    if !p.operands().is_empty() {
        return Err(USAGE.into());
    }
    if o.srvfdfile.is_some() && o.srv.is_some() {
        return Err(format!("-S cannot be used with -r or -s\n{USAGE}"));
    }
    Ok(o)
}

fn readn(rd: &mut dyn Read, buf: &mut [u8]) -> Result<usize, String> {
    let mut t = 0;
    while t < buf.len() {
        match rd.read(&mut buf[t..]) {
            Ok(0) => break,
            Ok(n) => t += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(t)
}

/// The `impo` preamble's arguments, to the NUL (a newline is one).
fn impo_args(rd: &mut dyn Read) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut c = [0u8; 1];
    loop {
        match rd.read(&mut c) {
            Ok(0) => return Err("connection closed while reading arguments".into()),
            Ok(_) => {}
            Err(e) => return Err(format!("can't read impo arguments: {e}")),
        }
        if c[0] == b'\n' || c[0] == 0 {
            break;
        }
        buf.push(c[0]);
        if buf.len() >= 128 {
            return Err("import parameters too long".into());
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Check the impo arguments: only `nofilter clear` is served here.
pub fn check_impo(args: &str) -> Result<(), String> {
    let words = r9_cmdlib::tokenize(args).unwrap_or_default();
    let [filter, enc] = words.as_slice() else {
        return Err(format!("impo arguments invalid: impo{args}..."));
    };
    match filter.as_str() {
        "nofilter" => {}
        "aan" => return Err("import filter argument unsupported: aan (no aan in a mesh-only exportfs)".into()),
        other => return Err(format!("import filter argument unsupported: {other}")),
    }
    match enc.as_str() {
        "clear" => Ok(()),
        "tls" => Err("exportfs: tls has not yet been implemented".into()),
        other => Err(format!(
            "import encryption proto unsupported: {other} (the channel's sealing is the mesh's)"
        )),
    }
}

/// exportfs's `main` after the flags: the tree to serve (named on the
/// command line or read from the conversation and acked `OK`), an
/// optional `impo` preamble, then the file service until end of file.
/// `Ok` is `fatal(nil)`: the conversation ended.
pub fn run(o: &Opts, mut rd: Box<dyn Read + Send>, mut wr: Box<dyn Write + Send>) -> Result<(), String> {
    let patterns = o.patternfile.as_deref().map(Patterns::load).transpose()?;
    let srvfd = o.srvfdfile.as_deref().map(|f| sys::open_srv(f).map_err(|e| format!("open {f}: {e}"))).transpose()?;
    let debug: Option<Box<dyn Write + Send>> = if o.dbg {
        let f = o.dbfile.as_deref().unwrap_or("/tmp/exportdb");
        std::fs::File::create(f).ok().map(|f| Box::new(f) as Box<dyn Write + Send>)
    } else {
        None
    };
    sys::detach_notes();
    let msize = if o.msize == 0 { DEFAULT_MSIZE } else { o.msize };

    let base = if srvfd.is_some() {
        ".".to_string()
    } else if let Some(srv) = &o.srv {
        match sys::enter(srv) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(wr, "chdir(\"{srv}\"): {e}");
                return Err(e);
            }
        }
    } else {
        let mut buf = [0u8; 127];
        let n = match rd.read(&mut buf) {
            Ok(n) => n,
            Err(e) => {
                let _ = writeln!(wr, "read(0): {e}");
                return Err(e.to_string());
            }
        };
        let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
        let tree = String::from_utf8_lossy(&buf[..end]).into_owned();
        match sys::enter(&tree) {
            Ok(b) => b,
            Err(e) => {
                let _ = writeln!(wr, "chdir({n}:\"{tree}\"): {e}");
                return Err(e);
            }
        }
    };
    if o.srv.is_none() && srvfd.is_none() {
        wr.write_all(b"OK").and_then(|_| wr.flush()).map_err(|_| "open ack write".to_string())?;
    }

    let mut initial = [0u8; 4];
    let n = readn(&mut *rd, &mut initial)?;
    if n == 0 {
        return Ok(());
    }
    if n < 4 {
        return Err("can't read initial string".into());
    }
    let ini: Vec<u8> = if &initial == b"impo" {
        check_impo(&impo_args(&mut *rd)?)?;
        Vec::new()
    } else {
        initial.to_vec()
    };

    let srv = Srv::new(base, wr, Config { readonly: o.readonly, patterns, msize, srvfd, debug })?;
    let mut rd = std::io::Cursor::new(ini).chain(rd);
    srv.serve(&mut rd)
}

#[cfg(test)]
mod tests;
