//! `archivetools` — Harvey's compression, archive and archive-filesystem
//! tools in one multi-call binary.
//!
//! As `gzip`, `tar`, `vacfs`… (the name the program was run under) it is that
//! tool; as `archivetools <tool> …` it names the tool first.  `-l` lists the
//! names it answers to.  Every codec and format here is pure Rust.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::path::Path;

pub mod archivefs;
pub mod bzip2;
pub mod cpio;
pub mod crc32;
pub mod deflate;
pub mod gzip;
pub mod lzip;
pub mod lzw;
pub mod oldfs;
pub mod tar;
pub mod tarsplit;
pub mod vac;
pub mod vacfs;
pub mod venti_dev;
pub mod zip;

pub use archivefs::{Node, Tree, TreeFs};

/// The tools this binary answers to.
pub const TOOLS: &[&str] = &[
    "gzip", "gunzip", "bzip2", "bunzip2", "lzip", "compress", "uncompress", "tar", "tarsplit",
    "vac", "unvac", "vacfs", "tarfs", "zipfs", "cpiofs", "v6fs", "v10fs", "32vfs", "tpfs",
    "tapfs",
];

/// The tool `name` runs: itself, or an image's `h<tool>` name (the aarch64
/// boot images stage `tar` as `htar`).
pub fn canonical(name: &str) -> Option<&str> {
    if TOOLS.contains(&name) {
        return Some(name);
    }
    name.strip_prefix('h').filter(|tool| TOOLS.contains(tool))
}

/// Run one tool; the exit status.
pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let outcome = match tool {
        "gzip" | "gunzip" => codec(tool, args, stdin, stdout, Codec::Gzip),
        "bzip2" | "bunzip2" => codec(tool, args, stdin, stdout, Codec::Bzip2),
        "lzip" => codec(tool, args, stdin, stdout, Codec::Lzip),
        "compress" | "uncompress" => codec(tool, args, stdin, stdout, Codec::Compress),
        "tar" => tar_cli(args, stdin, stdout),
        "tarsplit" => tarsplit_cli(args, stdin, stdout),
        "vac" => vac_cli(args, stdin),
        "unvac" => unvac_cli(args),
        "vacfs" => vacfs_cli(args, stdin, stdout),
        "tarfs" | "zipfs" | "cpiofs" | "v6fs" | "v10fs" | "32vfs" | "tpfs" | "tapfs" => {
            tapefs_cli(tool, args, stdin, stdout)
        }
        other => Err(format!("archivetools: unknown tool {other}")),
    };
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(stderr, "{error}");
            1
        }
    }
}

#[derive(Clone, Copy)]
enum Codec {
    Gzip,
    Bzip2,
    Lzip,
    Compress,
}

fn codec(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    codec: Codec,
) -> Result<(), String> {
    let mut decompress = tool.starts_with('u') || tool == "gunzip" || tool == "bunzip2";
    let mut keep = false;
    let mut to_stdout = false;
    let mut files = Vec::new();
    let mut at = 0;
    while at < args.len() {
        let argument = &args[at];
        if argument == "--" {
            files.extend(args[at + 1..].iter().cloned());
            break;
        }
        if argument.starts_with('-') && argument.len() > 1 {
            for letter in argument[1..].chars() {
                match letter {
                    'd' => decompress = true,
                    'c' => to_stdout = true,
                    'k' => keep = true,
                    'f' | 'v' | '9' => {}
                    '1'..='8' => {}
                    other => return Err(format!("{tool}: unknown option -{other}")),
                }
            }
        } else {
            files.push(argument.clone());
        }
        at += 1;
    }
    let transform = |data: &[u8]| -> Result<Vec<u8>, String> {
        match (codec, decompress) {
            (Codec::Gzip, false) => Ok(gzip::encode(data, None)),
            (Codec::Gzip, true) => gzip::decode(data),
            (Codec::Bzip2, false) => Ok(bzip2::encode(data)),
            (Codec::Bzip2, true) => bzip2::decode(data),
            (Codec::Lzip, false) => Ok(lzip::encode(data)),
            (Codec::Lzip, true) => lzip::decode(data),
            (Codec::Compress, false) => Ok(lzw::encode(data, 16)),
            (Codec::Compress, true) => lzw::decode(data),
        }
    };
    if files.is_empty() {
        let mut data = Vec::new();
        stdin.read_to_end(&mut data).map_err(|error| format!("{tool}: {error}"))?;
        stdout.write_all(&transform(&data)?).map_err(|error| format!("{tool}: {error}"))?;
        return Ok(());
    }
    for name in files {
        let data = std::fs::read(&name).map_err(|error| format!("{tool}: {name}: {error}"))?;
        let out = transform(&data)?;
        if to_stdout {
            stdout.write_all(&out).map_err(|error| format!("{tool}: {error}"))?;
            continue;
        }
        let target = output_name(&name, codec, decompress);
        std::fs::write(&target, out).map_err(|error| format!("{tool}: {target}: {error}"))?;
        if !keep && target != name {
            let _ = std::fs::remove_file(&name);
        }
    }
    Ok(())
}

fn output_name(name: &str, codec: Codec, decompress: bool) -> String {
    let suffix = match codec {
        Codec::Gzip => ".gz",
        Codec::Bzip2 => ".bz2",
        Codec::Lzip => ".lz",
        Codec::Compress => ".Z",
    };
    if decompress {
        if let Some(stem) = name.strip_suffix(suffix) {
            return stem.to_string();
        }
        if codec_is_name(name) {
            return format!("{name}.out");
        }
        format!("{name}.out")
    } else {
        format!("{name}{suffix}")
    }
}

fn codec_is_name(name: &str) -> bool {
    name.ends_with(".tgz") || name.ends_with(".tbz2") || name.ends_with(".tlz")
}

fn tar_cli(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let mut create = false;
    let mut extract = false;
    let mut list = false;
    let mut verbose = false;
    let mut gzip_it = false;
    let mut keep = false;
    let mut preserve = false;
    let mut archive: Option<String> = None;
    let mut operands = Vec::new();
    let mut at = 0;
    // Accept both `tar cf archive dir` and `tar -cf archive dir`.
    if let Some(first) = args.first()
        && !first.starts_with('-')
    {
        {
            for letter in first.chars() {
                match letter {
                    'c' => create = true,
                    'x' => extract = true,
                    't' => list = true,
                    'v' => verbose = true,
                    'z' => gzip_it = true,
                    'k' => keep = true,
                    'p' => preserve = true,
                    'f' | 'b' => {
                        at += 1;
                        archive = args.get(at).cloned();
                    }
                    other => return Err(format!("tar: unknown flag {other}")),
                }
            }
            at += 1;
        }
    }
    while at < args.len() {
        let argument = &args[at];
        if argument.starts_with('-') && argument.len() > 1 {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut i = 0;
            while i < letters.len() {
                match letters[i] {
                    'c' => create = true,
                    'x' => extract = true,
                    't' => list = true,
                    'v' => verbose = true,
                    'z' => gzip_it = true,
                    'k' => keep = true,
                    'p' => preserve = true,
                    'f' => {
                        if i + 1 < letters.len() {
                            archive = Some(letters[i + 1..].iter().collect());
                            i = letters.len();
                            continue;
                        }
                        at += 1;
                        archive = args.get(at).cloned();
                    }
                    'b' => {
                        at += 1;
                    }
                    other => return Err(format!("tar: unknown option -{other}")),
                }
                i += 1;
            }
        } else {
            operands.push(argument.clone());
        }
        at += 1;
    }
    let modes = u8::from(create) + u8::from(extract) + u8::from(list);
    if modes != 1 {
        return Err("usage: tar (c|x|t)[vz]f archive [file ...]".into());
    }
    if create {
        let mut entries = Vec::new();
        for operand in &operands {
            collect(Path::new(operand), operand, &mut entries)?;
        }
        let mut data = tar::pack(&entries);
        if gzip_it {
            data = gzip::encode(&data, None);
        }
        match &archive {
            Some(path) => std::fs::write(path, data)
                .map_err(|error| format!("tar: {path}: {error}"))?,
            None => stdout.write_all(&data).map_err(|error| format!("tar: {error}"))?,
        }
        return Ok(());
    }
    let mut data = match &archive {
        Some(path) => std::fs::read(path).map_err(|error| format!("tar: {path}: {error}"))?,
        None => {
            let mut data = Vec::new();
            stdin.read_to_end(&mut data).map_err(|error| format!("tar: {error}"))?;
            data
        }
    };
    if gzip_it {
        data = gzip::decode(&data)?;
    }
    let entries = tar::entries(&data)?;
    if list {
        for entry in &entries {
            if verbose {
                writeln!(stdout, "{:o} {} {}", entry.mode, entry.mtime, entry.path)
                    .map_err(|error| format!("tar: {error}"))?;
            } else {
                writeln!(stdout, "{}", entry.path)
                    .map_err(|error| format!("tar: {error}"))?;
            }
        }
        return Ok(());
    }
    let selected = |path: &str| operands.is_empty() || operands.iter().any(|op| path.starts_with(op));
    for entry in &entries {
        if !selected(&entry.path) {
            continue;
        }
        if verbose {
            writeln!(stdout, "{}", entry.path).map_err(|error| format!("tar: {error}"))?;
        }
        extract_entry(entry, keep, preserve)?;
    }
    Ok(())
}

fn collect(path: &Path, name: &str, out: &mut Vec<tar::Entry>) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|error| format!("tar: {name}: {error}"))?;
    let mode = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o777
        }
        #[cfg(not(unix))]
        {
            if meta.is_dir() { 0o755 } else { 0o644 }
        }
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if meta.is_dir() {
        out.push(tar::Entry {
            path: name.trim_start_matches("./").to_string(),
            mode,
            mtime,
            kind: tar::Kind::Dir,
            ..tar::Entry::default()
        });
        let mut children: Vec<_> = std::fs::read_dir(path)
            .map_err(|error| format!("tar: {name}: {error}"))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("tar: {name}: {error}"))?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let child_name = format!("{}/{}", name.trim_end_matches('/'), child.file_name().to_string_lossy());
            collect(&child.path(), &child_name, out)?;
        }
    } else if meta.is_file() {
        let data = std::fs::read(path).map_err(|error| format!("tar: {name}: {error}"))?;
        out.push(tar::Entry {
            path: name.trim_start_matches("./").to_string(),
            mode,
            mtime,
            kind: tar::Kind::File,
            data,
            ..tar::Entry::default()
        });
    }
    Ok(())
}

fn extract_entry(entry: &tar::Entry, keep: bool, preserve: bool) -> Result<(), String> {
    let path = safe_path(&entry.path)?;
    let path = Path::new(&path);
    check_no_symlinks_in_path(path)?;
    match entry.kind {
        tar::Kind::Dir => {
            std::fs::create_dir_all(path)
                .map_err(|error| format!("tar: {}: {error}", path.display()))?;
        }
        tar::Kind::File => {
            if keep && path.exists() {
                return Ok(());
            }
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("tar: {}: {error}", parent.display()))?;
            }
            if let Ok(meta) = std::fs::symlink_metadata(path) {
                if meta.file_type().is_symlink() {
                    let _ = std::fs::remove_file(path);
                }
            }
            std::fs::write(path, &entry.data)
                .map_err(|error| format!("tar: {}: {error}", path.display()))?;
        }
        tar::Kind::Symlink => {
            safe_link(path, &entry.link)?;
            #[cfg(unix)]
            {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("tar: {}: {error}", parent.display()))?;
                }
                let _ = std::fs::remove_file(path);
                std::os::unix::fs::symlink(&entry.link, path)
                    .map_err(|error| format!("tar: {}: {error}", path.display()))?;
            }
        }
        tar::Kind::Hardlink => {
            safe_link(path, &entry.link)?;
            return Ok(());
        }
    }
    if preserve {
        set_mode(path, entry.mode);
    }
    Ok(())
}

fn safe_path(name: &str) -> Result<String, String> {
    let trimmed = name.strip_prefix("./").unwrap_or(name);
    let check = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if check.is_empty()
        || check.starts_with('/')
        || check.starts_with('\\')
        || check.split('/').any(|part| part == ".." || part.is_empty())
    {
        return Err(format!("tar: refusing unsafe path {name}"));
    }
    Ok(trimmed.to_string())
}

fn safe_link(path: &Path, link: &str) -> Result<(), String> {
    if link.is_empty() || link.starts_with('/') || link.starts_with('\\') {
        return Err(format!("tar: refusing unsafe symlink target {link}"));
    }
    let mut depth: isize = 0;
    if let Some(parent) = path.parent() {
        for comp in parent.components() {
            match comp {
                std::path::Component::Normal(_) => depth += 1,
                std::path::Component::ParentDir => depth -= 1,
                _ => {}
            }
        }
    }
    for part in link.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            depth -= 1;
            if depth < 0 {
                return Err(format!("tar: refusing escaping symlink target {link}"));
            }
        } else {
            depth += 1;
        }
    }
    Ok(())
}

fn check_no_symlinks_in_path(path: &Path) -> Result<(), String> {
    let mut current = std::path::PathBuf::new();
    if let Some(parent) = path.parent() {
        for component in parent.components() {
            current.push(component);
            if let Ok(meta) = std::fs::symlink_metadata(&current) {
                if meta.file_type().is_symlink() {
                    return Err(format!(
                        "tar: refusing to write through symlink {}",
                        current.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn tarsplit_cli(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let mut prefix = "ts.".to_string();
    let mut limit = 512 * 1024 * 1024usize;
    let mut files = Vec::new();
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "-p" => {
                at += 1;
                prefix = args.get(at).ok_or("tarsplit: -p needs a prefix")?.clone();
            }
            "-s" => {
                at += 1;
                limit = args
                    .get(at)
                    .ok_or("tarsplit: -s needs a size")?
                    .parse()
                    .map_err(|_| "tarsplit: bad size")?;
            }
            other => files.push(other.to_string()),
        }
        at += 1;
    }
    let mut data = Vec::new();
    if files.is_empty() {
        stdin.read_to_end(&mut data).map_err(|error| format!("tarsplit: {error}"))?;
    } else {
        for file in files {
            let mut piece = Vec::new();
            std::fs::File::open(&file)
                .and_then(|mut f| f.read_to_end(&mut piece))
                .map_err(|error| format!("tarsplit: {file}: {error}"))?;
            data.extend_from_slice(&piece);
        }
    }
    for (name, volume) in tarsplit::split(&data, limit, &prefix)? {
        std::fs::write(name.as_str(), volume).map_err(|error| format!("tarsplit: {name}: {error}"))?;
    }
    let _ = stdout;
    Ok(())
}

fn venti_path(args: &[String]) -> (String, Vec<String>) {
    let mut path = "vac.venti".to_string();
    let mut rest = Vec::new();
    let mut at = 0;
    while at < args.len() {
        if args[at] == "-f" {
            at += 1;
            if let Some(value) = args.get(at) {
                path = value.clone();
            }
        } else {
            rest.push(args[at].clone());
        }
        at += 1;
    }
    (path, rest)
}

fn open_venti(path: &str) -> Result<vac::VentiBlocks<venti_dev::FileDev>, String> {
    const SIZE: u64 = 64 * 1024 * 1024;
    let file = Path::new(path);
    let dev = if file.exists() {
        venti_dev::FileDev::open(file)?
    } else {
        let mut dev = venti_dev::FileDev::create(file, SIZE)?;
        venti::format::format(&mut dev).map_err(|error| format!("vac: format: {error:?}"))?;
        dev
    };
    vac::VentiBlocks::open(dev, 64 * 1024 * 1024)
}

fn vac_cli(args: &[String], stdin: &mut dyn Read) -> Result<(), String> {
    let (path, rest) = venti_path(args);
    let source = rest.first().ok_or("usage: vac [-f venti] directory")?;
    let source = if source == "-" {
        let _ = stdin;
        return Err("vac: packing stdin is not supported".into());
    } else {
        Path::new(source)
    };
    let mut blocks = open_venti(&path)?;
    let score = vac::pack(source, &mut blocks)?;
    println!("{}", vac::hex(&score));
    Ok(())
}

fn unvac_cli(args: &[String]) -> Result<(), String> {
    let (path, rest) = venti_path(args);
    if rest.len() != 2 {
        return Err("usage: unvac [-f venti] score directory".into());
    }
    let score = vac::parse_score(&rest[0])?;
    let blocks = open_venti(&path)?;
    vac::unpack(&blocks, &score, Path::new(&rest[1]))
}

fn vacfs_cli(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let (path, rest) = venti_path(args);
    let score = vac::parse_score(rest.first().ok_or("usage: vacfs [-f venti] score")?)?;
    let blocks = open_venti(&path)?;
    let mut fs = vacfs::VacFs::new(Box::new(blocks), score);
    serve_stdio(&mut fs, stdin, stdout)
}

fn tapefs_cli(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let name = args
        .iter()
        .find(|argument| !argument.starts_with('-'))
        .ok_or_else(|| format!("usage: {tool} archive"))?;
    let data = std::fs::read(name).map_err(|error| format!("{tool}: {name}: {error}"))?;
    let (entries, label) = match tool {
        "tarfs" | "tapfs" | "tpfs" => (tar::entries(&data)?, tool),
        "zipfs" => (zip::entries(&data)?, "zipfs"),
        "cpiofs" => (cpio::entries(&data)?, "cpiofs"),
        "v6fs" => (oldfs::entries(oldfs::Format::V6, &data)?, "v6fs"),
        "v10fs" => (oldfs::entries(oldfs::Format::V10, &data)?, "v10fs"),
        "32vfs" => (oldfs::entries(oldfs::Format::V32, &data)?, "32vfs"),
        other => return Err(format!("{other}: no such archive format")),
    };
    let label: &'static str = match label {
        "tarfs" => "tarfs",
        "tapfs" => "tapfs",
        "tpfs" => "tpfs",
        "zipfs" => "zipfs",
        "cpiofs" => "cpiofs",
        "v6fs" => "v6fs",
        "v10fs" => "v10fs",
        "32vfs" => "32vfs",
        _ => "archivefs",
    };
    let mut fs = TreeFs::new(Tree::from_entries(&entries), label);
    serve_stdio(&mut fs, stdin, stdout)
}

fn serve_stdio<H: r9_9p::Handler>(
    handler: &mut H,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    struct Conn<'a> {
        input: &'a mut dyn Read,
        output: &'a mut dyn Write,
    }
    impl Read for Conn<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }
    impl Write for Conn<'_> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.output.flush()
        }
    }
    let mut conn = Conn { input: stdin, output: stdout };
    r9_9p::serve(&mut conn, handler).map_err(|error| format!("9P: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_safe_path_rejects_unsafe() {
        assert!(safe_path("/etc/passwd").is_err());
        assert!(safe_path("../foo").is_err());
        assert!(safe_path("foo/../../bar").is_err());
        assert!(safe_path("").is_err());
        assert!(safe_path("foo//bar").is_err());
        assert_eq!(safe_path("foo/bar").unwrap(), "foo/bar");
        assert_eq!(safe_path("./foo/bar").unwrap(), "foo/bar");
    }

    #[test]
    fn test_safe_symlink_rejects_escapes() {
        let entry_abs = tar::Entry {
            path: "evil_sym".into(),
            kind: tar::Kind::Symlink,
            link: "/etc/passwd".into(),
            ..tar::Entry::default()
        };
        assert!(extract_entry(&entry_abs, false, false).is_err());

        let entry_rel = tar::Entry {
            path: "sub/evil_sym".into(),
            kind: tar::Kind::Symlink,
            link: "../../outside".into(),
            ..tar::Entry::default()
        };
        assert!(extract_entry(&entry_rel, false, false).is_err());

        // Safe relative symlink that stays inside
        let entry_ok = tar::Entry {
            path: "sub/dir/safe_sym".into(),
            kind: tar::Kind::Symlink,
            link: "../sibling".into(),
            ..tar::Entry::default()
        };
        assert!(safe_link(Path::new(&entry_ok.path), &entry_ok.link).is_ok());
    }

    #[test]
    fn test_pax_malformed_length_no_panic() {
        // PAX record where specified length <= space position
        let mut pax_path = None;
        let mut pax_link = None;
        let mut pax_mtime = None;
        let malformed = b"1 \n";
        assert!(tar::parse_pax_test(malformed, &mut pax_path, &mut pax_link, &mut pax_mtime).is_err());
    }
}

