//! `vwhois`: Plan 9 identity and face lookup, with seeemail plumber dispatch.
//!
//! The pure core (`parse_address`, `FaceDict`, `build_plumb_message`,
//! `parse_args`, `parse_principal`) is separated from plumber/file I/O so
//! the host tests cover all parsing and wire encoding.

#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use r9_plumb::{Plumbattr, Plumbmsg};

pub const DEFAULT_DOMAIN: &str = "#e/site";
pub const DEFAULT_FACE_DIR: &str = "/lib/face";
pub const USAGE: &str = "usage: vwhois [-p] [-d face_dir] address|user ...";

/// Parse `user`, `user@domain`, or `domain!user` into `(user, domain)`.
/// A bare user defaults to the local mesh domain `#e/site`.
pub fn parse_address(input: &str) -> Option<(String, String)> {
    let s = input.trim();
    if s.is_empty() || s.chars().any(|c| c.is_whitespace()) {
        return None;
    }
    if let Some((user, domain)) = s.split_once('@') {
        if user.is_empty()
            || domain.is_empty()
            || user.contains('@')
            || domain.contains('@')
            || user.contains('!')
            || domain.contains('!')
        {
            return None;
        }
        return Some((user.to_string(), domain.to_string()));
    }
    if let Some((domain, user)) = s.split_once('!') {
        if user.is_empty()
            || domain.is_empty()
            || user.contains('!')
            || domain.contains('!')
            || user.contains('@')
            || domain.contains('@')
        {
            return None;
        }
        return Some((user.to_string(), domain.to_string()));
    }
    Some((s.to_string(), DEFAULT_DOMAIN.to_string()))
}

/// `<user>@<domain>`, the canonical address carried in plumb messages.
pub fn canonical_address(user: &str, domain: &str) -> String {
    format!("{user}@{domain}")
}

/// A Plan 9 face dictionary (`/lib/face/.dict`): `<domain>/<user> <path>`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FaceDict {
    pub entries: Vec<(String, String)>,
}

impl FaceDict {
    pub fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        for raw in text.lines() {
            let line = raw.trim();
            if line.is_empty() || line == "#" || line.starts_with("# ") || line.starts_with("#\t") {
                continue;
            }
            let mut split = line.splitn(2, char::is_whitespace);
            let key = split.next().unwrap_or("").trim();
            let path = split.next().unwrap_or("").trim();
            if !key.is_empty() && !path.is_empty() {
                entries.push((key.to_string(), path.to_string()));
            }
        }
        Self { entries }
    }

    pub fn load(face_dir: &Path) -> Self {
        match fs::read_to_string(face_dir.join(".dict")) {
            Ok(text) => Self::parse(&text),
            Err(_) => Self::default(),
        }
    }

    fn get(&self, key: &str) -> Option<&str> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// Exact `<domain>/<user>`, then domain wildcard `*/<user>`, then the
    /// dictionary's `unknown` / `*/*` / `*` fallback.
    pub fn lookup(&self, user: &str, domain: &str) -> Option<&str> {
        let exact = format!("{domain}/{user}");
        self.get(&exact)
            .or_else(|| self.get(&format!("*/{user}")))
            .or_else(|| self.get("unknown"))
            .or_else(|| self.get("*/*"))
            .or_else(|| self.get("*"))
    }

    pub fn lookup_address(&self, address: &str) -> Option<&str> {
        let (user, domain) = parse_address(address)?;
        self.lookup(&user, &domain)
    }

    /// Resolve the face path against `face_dir`; absolute paths stay as-is.
    pub fn face_path(&self, user: &str, domain: &str, face_dir: &Path) -> Option<String> {
        let path = self.lookup(user, domain)?;
        let p = Path::new(path);
        if p.is_absolute() {
            Some(path.to_string())
        } else {
            Some(face_dir.join(p).display().to_string())
        }
    }
}

/// BLAKE3 digest of `data` as lowercase hex.
pub fn digest_hex(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

/// The `seemail` plumb message `faces(1)` consumes for one address.
pub fn build_plumb_message(address: &str) -> Plumbmsg {
    build_plumb_message_wdir(address, "/")
}

pub fn build_plumb_message_wdir(address: &str, wdir: &str) -> Plumbmsg {
    let s = address.trim();
    let addr = match parse_address(s) {
        Some((user, domain)) => canonical_address(&user, &domain),
        None => s.to_string(),
    };
    let digest = digest_hex(addr.as_bytes());
    Plumbmsg {
        src: b"vwhois".to_vec(),
        dst: b"faces".to_vec(),
        wdir: wdir.as_bytes().to_vec(),
        r#type: b"seemail".to_vec(),
        attr: vec![
            Plumbattr::new("mailtype", "new"),
            Plumbattr::new("sender", &addr),
            Plumbattr::new("digest", &digest),
        ],
        data: addr.into_bytes(),
    }
}

/// Parsed command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    pub print: bool,
    pub face_dir: String,
    pub addresses: Vec<String>,
}

/// Parse `vwhois [-p] [-d <face_dir>] <address|user> ...`.
pub fn parse_args(args: &[String]) -> Result<Opts, String> {
    let mut print = false;
    let mut face_dir = DEFAULT_FACE_DIR.to_string();
    let mut addresses = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--" {
            addresses.extend(args[i + 1..].iter().cloned());
            break;
        }
        if a.starts_with('-') && a.len() > 1 {
            match a.as_str() {
                "-p" => print = true,
                "-h" | "--help" => return Err(USAGE.to_string()),
                "-d" => {
                    i += 1;
                    if i >= args.len() {
                        return Err(format!("vwhois: -d needs a face directory\n{USAGE}"));
                    }
                    face_dir = args[i].clone();
                }
                _ => {
                    if let Some(rest) = a.strip_prefix("-d") {
                        face_dir = rest.to_string();
                    } else {
                        return Err(format!("vwhois: unknown flag {a}\n{USAGE}"));
                    }
                }
            }
        } else {
            addresses.push(a.clone());
        }
        i += 1;
    }
    if addresses.is_empty() {
        return Err(USAGE.to_string());
    }
    Ok(Opts { print, face_dir, addresses })
}

/// Look up `user` in `/adm/users` or a mesh `/n/dom/<domain>/users` text.
pub fn parse_principal(text: &str, user: &str) -> Option<String> {
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.contains(':') {
            let fields: Vec<&str> = line.split(':').collect();
            let (login, name) = if fields.len() >= 4 {
                (fields[1].trim(), fields[3].trim())
            } else if fields.len() >= 2 {
                (fields[0].trim(), fields[1].trim())
            } else {
                (fields[0].trim(), "")
            };
            if login == user {
                let info = if name.is_empty() { login } else { name };
                return Some(info.to_string());
            }
        } else {
            let mut words = line.split_whitespace();
            let login = words.next().unwrap_or("");
            if login == user {
                let rest: Vec<&str> = words.collect();
                let info = if rest.is_empty() { login } else { &rest.join(" ") };
                return Some(info.to_string());
            }
        }
    }
    None
}

/// Resolve principal information from the local `adm_users` file, then the
/// mesh domain's `dom_root/<domain>/users` when present.
pub fn resolve_principal_at(
    user: &str,
    domain: &str,
    adm_users: &Path,
    dom_root: &Path,
) -> Option<String> {
    if let Ok(text) = fs::read_to_string(adm_users) {
        if let Some(info) = parse_principal(&text, user) {
            return Some(info);
        }
    }
    if let Ok(text) = fs::read_to_string(dom_root.join(domain).join("users")) {
        if let Some(info) = parse_principal(&text, user) {
            return Some(info);
        }
    }
    None
}

pub fn format_print_line(address: &str, face_path: Option<&str>, principal: Option<&str>) -> String {
    format!(
        "{address}\t{}\t{}\n",
        face_path.unwrap_or("-"),
        principal.unwrap_or("-")
    )
}

/// Run the command over any output stream and plumber opener. Without `-p`,
/// an unavailable plumber falls back to print mode.
pub fn run(
    args: &[String],
    wdir: &str,
    out: &mut dyn Write,
    open: &mut dyn FnMut() -> io::Result<Box<dyn Write>>,
    adm_users: &Path,
    dom_root: &Path,
) -> Result<(), String> {
    let opts = parse_args(args)?;
    let face_dir = Path::new(&opts.face_dir);
    let dict = FaceDict::load(face_dir);
    let mut plumb: Option<Box<dyn Write>> =
        if opts.print { None } else { open().ok() };
    for raw in &opts.addresses {
        let (user, domain) = parse_address(raw)
            .ok_or_else(|| format!("vwhois: bad address: {raw}"))?;
        let canonical = canonical_address(&user, &domain);
        if let Some(fd) = plumb.as_mut() {
            let msg = build_plumb_message_wdir(&canonical, wdir);
            r9_plumb::send(fd, &msg).map_err(|e| format!("vwhois: can't send plumb message: {e}"))?;
        } else {
            let face_path = dict.face_path(&user, &domain, face_dir);
            let principal = resolve_principal_at(&user, &domain, adm_users, dom_root);
            out.write_all(
                format_print_line(&canonical, face_path.as_deref(), principal.as_deref()).as_bytes(),
            )
            .map_err(|e| format!("vwhois: write error: {e}"))?;
        }
    }
    Ok(())
}
