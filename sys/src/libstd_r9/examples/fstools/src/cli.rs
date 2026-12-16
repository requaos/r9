//! The multi-call command implementations: parsing, host files and the
//! 9P serve loop.

use std::io::{self, Read, Write};
use std::path::Path;

use r9_9p::postmount;

pub fn run(
    tool: &str,
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> u8 {
    let outcome = match tool {
        "fdisk" | "mbr" => fdisk_cli(tool, args, stdout),
        "prep" => prep_cli(args, stdout),
        "partfs" => partfs_cli(args, stdin, stdout),
        "format" => format_cli(args, stdout),
        "mkfs" => mkfs_cli(args, stdout),
        "mkext" => mkext_cli(args),
        "exsort" => exsort_cli(args, stdin, stdout),
        "dump9660" => dump9660_cli(args, stdout),
        "mk9660" => mk9660_cli(args),
        "9660srv" | "cdfs" => iso_serve_cli(tool, args, stdin, stdout),
        "dossrv" => dos_serve_cli(args, stdin, stdout),
        "ext2srv" => ext2_serve_cli(args, stdin, stdout),
        "srvfs" => srvfs_cli(args, stdin, stdout),
        "pipefile" => pipefile_cli(args, stdin, stdout),
        "archfs" => archfs_cli(args, stdin, stdout),
        "lnfs" => lnfs_cli(args, stdout, true),
        "unlnfs" => lnfs_cli(args, stdout, false),
        "wikifs" => wikifs_cli(args, stdin, stdout),
        "history" => history_cli(args, stdout),
        "updatedb" => updatedb_cli(args, stdout),
        "applychanges" => applychanges_cli(args),
        "applylog" => applylog_cli(args),
        "compactdb" => compactdb_cli(args, stdout),
        other => Err(crate::stub::not_ported(other)),
    };
    match outcome {
        Ok(()) => 0,
        Err(error) => {
            let _ = writeln!(stderr, "{error}");
            1
        }
    }
}

fn read_file(path: &str) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| format!("fstools: {path}: {error}"))
}

fn fdisk_cli(tool: &str, args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let mut gpt = false;
    let mut path = None;
    for argument in args {
        if argument == "-g" {
            gpt = true;
        } else if !argument.starts_with('-') {
            path = Some(argument.clone());
        }
    }
    let path = path.ok_or("usage: fdisk [-g] image")?;
    let image = read_file(&path)?;
    let is_gpt = image.len() >= 520 && &image[512..520] == b"EFI PART";
    if gpt || (is_gpt && tool != "mbr") {
        let table = crate::fdisk::Gpt::read(&image)?;
        for part in &table.parts {
            writeln!(
                stdout,
                "{}\t{}\t{}\t{}",
                part.first, part.last, part.name, hex(&part.type_guid)
            )
            .map_err(|error| format!("fdisk: {error}"))?;
        }
        return Ok(());
    }
    let sector = image.get(..512).ok_or("fdisk: image is too small")?;
    for (i, part) in crate::fdisk::read_mbr(sector)?.iter().enumerate() {
        writeln!(
            stdout,
            "p{}\t{}\t{}\t{}\t{}",
            i + 1,
            part.kind,
            part.start,
            part.sectors,
            if part.boot { "boot" } else { "" }
        )
        .map_err(|error| format!("fdisk: {error}"))?;
    }
    Ok(())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn prep_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let mut write = false;
    let mut default = false;
    let mut adds = Vec::new();
    let mut path = None;
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "-w" => write = true,
            "-d" => default = true,
            "-a" => {
                at += 1;
                adds.push(args.get(at).ok_or("prep: -a needs name:start:end")?.clone());
            }
            other => path = Some(other.to_string()),
        }
        at += 1;
    }
    let path = path.ok_or("usage: prep [-w] [-d] [-a name:start:end] image")?;
    let mut image = read_file(&path)?;
    let mut table = crate::prep::Table::read(&image).unwrap_or_default();
    if default {
        table = crate::prep::plan9_default((image.len() / 512) as u64);
    }
    for add in adds {
        let fields: Vec<&str> = add.split(':').collect();
        if fields.len() != 3 {
            return Err(format!("prep: bad partition {add}"));
        }
        table.parts.push(crate::prep::Part {
            name: fields[0].into(),
            start: fields[1].parse().map_err(|_| "prep: bad start")?,
            end: fields[2].parse().map_err(|_| "prep: bad end")?,
        });
    }
    table.validate()?;
    if write {
        table.write(&mut image)?;
        std::fs::write(&path, image).map_err(|error| format!("prep: {path}: {error}"))?;
    }
    for part in &table.parts {
        writeln!(stdout, "{}\t{}\t{}", part.name, part.start, part.end)
            .map_err(|error| format!("prep: {error}"))?;
    }
    Ok(())
}

/// partfs.c: `/dev` unless `-m`, `MBEFORE`, posted with `-s`.
pub fn partfs_post(o: &Opts) -> postmount::Post {
    postmount::Post::new(o.value('s'), Some(o.value('m').unwrap_or("/dev")), postmount::MBEFORE)
}

/// `partfs [-Dr] [-d sdname] [-m mtpt] [-p 9parts] [-s srvname]
/// diskimage`: the image's partitions served on a pipe and mounted
/// `MBEFORE` on `/dev` (partfs.c); 512-byte sectors.
fn partfs_cli(args: &[String], _stdin: &mut dyn Read, _stdout: &mut dyn Write) -> Result<(), String> {
    let (child, args) = postmount::split_child(args);
    let usage = "usage: partfs [-Dr] [-d sdname] [-m mtpt] [-p 9parts] [-s srvname] diskimage";
    let o = Opts::parse(args, "dmps", "Dr").map_err(|e| format!("partfs: {e}\n{usage}"))?;
    let [path] = o.operands.as_slice() else { return Err(usage.into()) };
    let backing = read_file(path)?;
    let table = crate::prep::Table::read(&backing)?;
    let mut fs = crate::partfs::PartFs::new(backing, 512, &table);
    match child {
        Some(child) => postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs)),
        None => postmount::start_tool(&partfs_post(&o), "partfs", crate::canonical, args),
    }
    .map_err(|e| format!("partfs: {e}"))
}

fn format_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let mut kind = crate::fat::FatKind::Fat16;
    let mut path = None;
    let mut sectors = None;
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "-t" => {
                at += 1;
                kind = match args.get(at).map(String::as_str) {
                    Some("fat12") => crate::fat::FatKind::Fat12,
                    Some("fat16") => crate::fat::FatKind::Fat16,
                    Some("fat32") => crate::fat::FatKind::Fat32,
                    _ => return Err("format: -t fat12|fat16|fat32".into()),
                };
            }
            other if !other.starts_with('-') => {
                if path.is_none() {
                    path = Some(other.to_string());
                } else {
                    sectors = Some(other.parse().map_err(|_| "format: bad sector count")?);
                }
            }
            other => return Err(format!("format: unknown option {other}")),
        }
        at += 1;
    }
    let path = path.ok_or("usage: format [-t kind] image [sectors]")?;
    let sectors = sectors.unwrap_or(16_384);
    let image = crate::fat::format(kind, sectors)?;
    std::fs::write(&path, &image).map_err(|error| format!("format: {path}: {error}"))?;
    writeln!(stdout, "{path}: {sectors} sectors").map_err(|error| format!("format: {error}"))
}

fn host_entries(root: &Path, prefix: &str, out: &mut Vec<crate::mkfs::Entry>) -> Result<(), String> {
    let meta = std::fs::metadata(root).map_err(|error| format!("fstools: {}: {error}", root.display()))?;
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
        out.push(crate::mkfs::Entry {
            path: prefix.trim_start_matches("./").trim_end_matches('/').to_string(),
            mode: mode | 0o040000,
            uid: "sys".into(),
            gid: "sys".into(),
            mtime,
            data: Vec::new(),
        });
        let mut children: Vec<_> = std::fs::read_dir(root)
            .map_err(|error| format!("fstools: {}: {error}", root.display()))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("fstools: {error}"))?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let name = format!("{}/{}", prefix.trim_end_matches('/'), child.file_name().to_string_lossy());
            host_entries(&child.path(), &name, out)?;
        }
    } else if meta.is_file() {
        let data = std::fs::read(root).map_err(|error| format!("fstools: {error}"))?;
        out.push(crate::mkfs::Entry {
            path: prefix.trim_start_matches("./").to_string(),
            mode: mode | 0o100000,
            uid: "sys".into(),
            gid: "sys".into(),
            mtime,
            data,
        });
    }
    Ok(())
}

fn mkfs_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let mut path = None;
    let mut proto = None;
    let mut source = ".".to_string();
    let mut operand = None;
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "-o" => {
                at += 1;
                path = Some(args.get(at).ok_or("mkfs: -o needs a path")?.clone());
            }
            "-p" => {
                at += 1;
                proto = Some(args.get(at).ok_or("mkfs: -p needs a path")?.clone());
            }
            "-r" => {
                at += 1;
                source = args.get(at).ok_or("mkfs: -r needs a directory")?.clone();
            }
            other if !other.starts_with('-') => operand = Some(other.to_string()),
            other => return Err(format!("mkfs: unknown option {other}")),
        }
        at += 1;
    }
    let entries = match proto {
        Some(proto) => {
            let text = String::from_utf8_lossy(&read_file(&proto)?).into_owned();
            crate::mkfs::read_proto(&text, Path::new(&source))?
        }
        None => {
            let root = operand.ok_or("usage: mkfs [-o archive] [-p proto [-r root]] directory")?;
            let mut entries = Vec::new();
            host_entries(Path::new(&root), "", &mut entries)?;
            entries
        }
    };
    let bytes = crate::mkfs::write(&entries);
    match path {
        Some(path) => std::fs::write(&path, bytes).map_err(|error| format!("mkfs: {path}: {error}")),
        None => stdout.write_all(&bytes).map_err(|error| format!("mkfs: {error}")),
    }
}

fn mkext_cli(args: &[String]) -> Result<(), String> {
    let mut path = None;
    let mut destination = None;
    for argument in args {
        if argument.starts_with('-') {
            continue;
        }
        if path.is_none() {
            path = Some(argument.clone());
        } else {
            destination = Some(argument.clone());
        }
    }
    let path = path.ok_or("usage: mkext archive directory")?;
    let destination = destination.ok_or("usage: mkext archive directory")?;
    let bytes = read_file(&path)?;
    let entries = crate::mkfs::read(&bytes)?;
    for entry in entries {
        let name = crate::mkfs::clean(&entry.path);
        if name.is_empty() {
            continue;
        }
        let target = Path::new(&destination).join(&name);
        if entry.mode & 0o040000 != 0 {
            std::fs::create_dir_all(&target)
                .map_err(|error| format!("mkext: {}: {error}", target.display()))?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| format!("mkext: {}: {error}", parent.display()))?;
            }
            std::fs::write(&target, entry.data)
                .map_err(|error| format!("mkext: {}: {error}", target.display()))?;
        }
    }
    Ok(())
}

fn exsort_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-'));
    let bytes = match path {
        Some(path) => read_file(path)?,
        None => {
            let mut bytes = Vec::new();
            stdin.read_to_end(&mut bytes).map_err(|error| format!("exsort: {error}"))?;
            bytes
        }
    };
    let mut entries = crate::mkfs::read(&bytes)?;
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    stdout.write_all(&crate::mkfs::write(&entries)).map_err(|error| format!("exsort: {error}"))
}

fn dump9660_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: dump9660 image")?;
    let image = read_file(path)?;
    for entry in crate::iso9660::read(&image)? {
        writeln!(
            stdout,
            "{:o}\t{}\t{}",
            entry.mode,
            entry.data.len(),
            entry.path
        )
        .map_err(|error| format!("dump9660: {error}"))?;
    }
    Ok(())
}

fn mk9660_specs(root: &Path, prefix: &str, out: &mut Vec<crate::iso9660::FileSpec>) -> Result<(), String> {
    let meta = std::fs::metadata(root).map_err(|error| format!("fstools: {}: {error}", root.display()))?;
    let mode = if meta.is_dir() { 0o755 } else { 0o644 };
    if meta.is_dir() {
        out.push(crate::iso9660::FileSpec {
            path: prefix.trim_matches('/').to_string(),
            data: Vec::new(),
            is_dir: true,
            mode,
        });
        let mut children: Vec<_> = std::fs::read_dir(root)
            .map_err(|error| format!("fstools: {}: {error}", root.display()))?
            .collect::<Result<_, _>>()
            .map_err(|error| format!("fstools: {error}"))?;
        children.sort_by_key(|entry| entry.file_name());
        for child in children {
            let name = format!("{}/{}", prefix.trim_end_matches('/'), child.file_name().to_string_lossy());
            mk9660_specs(&child.path(), &name, out)?;
        }
    } else if meta.is_file() {
        out.push(crate::iso9660::FileSpec {
            path: prefix.trim_start_matches('/').to_string(),
            data: std::fs::read(root).map_err(|error| format!("fstools: {error}"))?,
            is_dir: false,
            mode,
        });
    }
    Ok(())
}

fn mk9660_cli(args: &[String]) -> Result<(), String> {
    let mut path = None;
    let mut volume = "R9".to_string();
    let mut source = None;
    let mut at = 0;
    while at < args.len() {
        match args[at].as_str() {
            "-o" => {
                at += 1;
                path = Some(args.get(at).ok_or("mk9660: -o needs a path")?.clone());
            }
            "-v" => {
                at += 1;
                volume = args.get(at).ok_or("mk9660: -v needs a label")?.clone();
            }
            other => source = Some(other.to_string()),
        }
        at += 1;
    }
    let source = source.ok_or("usage: mk9660 [-o image] [-v label] directory")?;
    let path = path.ok_or("usage: mk9660 [-o image] [-v label] directory")?;
    let mut specs = Vec::new();
    mk9660_specs(Path::new(&source), "", &mut specs)?;
    let image = crate::iso9660::build(&specs, &volume)?;
    std::fs::write(&path, image).map_err(|error| format!("mk9660: {path}: {error}"))
}

/// The flags of Harvey's `ARGBEGIN`: `valued` take an argument, `toggles`
/// do not, and the operands start at the first word that is not a flag.
#[derive(Debug, Default)]
pub struct Opts {
    values: std::collections::BTreeMap<char, String>,
    toggles: std::collections::BTreeSet<char>,
    pub operands: Vec<String>,
}

impl Opts {
    pub fn parse(args: &[String], valued: &str, toggles: &str) -> Result<Opts, String> {
        let mut o = Opts::default();
        let mut at = 0;
        while at < args.len() {
            let arg = &args[at];
            if arg == "--" {
                at += 1;
                break;
            }
            let Some(letters) = arg.strip_prefix('-').filter(|l| !l.is_empty()) else { break };
            for (i, c) in letters.char_indices() {
                if valued.contains(c) {
                    let rest = &letters[i + c.len_utf8()..];
                    let value = if rest.is_empty() {
                        at += 1;
                        args.get(at).cloned().ok_or_else(|| format!("-{c} needs an argument"))?
                    } else {
                        rest.to_string()
                    };
                    o.values.insert(c, value);
                    break;
                }
                if !toggles.contains(c) {
                    return Err(format!("unknown option -{c}"));
                }
                o.toggles.insert(c);
            }
            at += 1;
        }
        o.operands = args[at.min(args.len())..].to_vec();
        Ok(o)
    }

    pub fn value(&self, c: char) -> Option<&str> {
        self.values.get(&c).map(String::as_str)
    }

    pub fn has(&self, c: char) -> bool {
        self.toggles.contains(&c)
    }
}

/// A disk server's command line: 9660srv.c and dossrv/ext2srv's
/// xfssrv.c.  `-s` serves the standard streams; otherwise the server is
/// posted as `/srv/<srvname>` and not mounted.
#[derive(Debug, PartialEq, Eq)]
pub struct DiskArgs {
    pub stdio: bool,
    pub device: Option<String>,
    pub srvname: String,
}

pub fn disk_args(
    args: &[String],
    default_srv: &str,
    valued: &str,
    toggles: &str,
) -> Result<DiskArgs, String> {
    let o = Opts::parse(args, valued, toggles)?;
    if o.operands.len() > 1 {
        return Err("too many operands".into());
    }
    Ok(DiskArgs {
        stdio: o.has('s'),
        device: o.value('f').map(str::to_string),
        srvname: o.operands.first().cloned().unwrap_or_else(|| default_srv.to_string()),
    })
}

#[allow(clippy::too_many_arguments)]
fn disk_server<H: r9_9p::Handler>(
    tool: &str,
    usage: &str,
    args: &[String],
    default_srv: &str,
    flags: (&str, &str),
    open: fn(&str) -> Result<H, String>,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let (child, args) = postmount::split_child(args);
    let d = disk_args(args, default_srv, flags.0, flags.1).map_err(|e| format!("{tool}: {e}\n{usage}"))?;
    let mut fs = crate::device::DeviceFs::new(d.device.clone(), open);
    if let Some(child) = child {
        return postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs));
    }
    if d.stdio {
        return serve(&mut fs, stdin, stdout);
    }
    let post = postmount::Post::new(Some(&d.srvname), None, postmount::MREPL);
    postmount::start_tool(&post, tool, crate::canonical, args).map_err(|e| format!("{tool}: {e}"))
}

fn open_iso(path: &str) -> Result<archivetools::TreeFs, String> {
    let entries = crate::iso9660::read(&read_file(path)?)?;
    Ok(archivetools::TreeFs::new(archivetools::Tree::from_entries(&entries), "9660srv"))
}

fn open_dos(path: &str) -> Result<crate::fat::DosFs, String> {
    Ok(crate::fat::DosFs::new(crate::fat::FatFs::open(read_file(path)?)?))
}

fn open_ext2(path: &str) -> Result<crate::ext2::Ext2Srv, String> {
    Ok(crate::ext2::Ext2Srv::new(crate::ext2::Ext2Fs::open(read_file(path)?)?))
}

/// `9660srv [-9Jrv] [-c n] [-s] [-f devicefile] [srvname]`: posted as
/// `/srv/9660` by default; the device is the attach name or `-f`'s.
fn iso_serve_cli(tool: &str, args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let usage = "usage: 9660srv [-v] [-9Jr] [-s] [-f devicefile] [srvname]";
    disk_server(tool, usage, args, "9660", ("cf", "9Jrsv"), open_iso, stdin, stdout)
}

/// `dossrv [-:rvp] [-s] [-f devicefile] [srvname]`: posted as `/srv/dos`.
fn dos_serve_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let usage = "usage: dossrv [-v] [-s] [-f devicefile] [srvname]";
    disk_server("dossrv", usage, args, "dos", ("f", ":rvps"), open_dos, stdin, stdout)
}

/// `ext2srv [-Dvsr] [-p passwd] [-g group] [-f devicefile] [srvname]`:
/// posted as `/srv/ext2`.
fn ext2_serve_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let usage = "usage: ext2srv [-v] [-s] [-r] [-p passwd] [-g group] [-f devicefile] [srvname]";
    disk_server("ext2srv", usage, args, "ext2", ("fgp", "Dvsr"), open_ext2, stdin, stdout)
}

/// `srvfs [-dR] [-p perm] [-P patternfile] [-e exportfs] srvname path`:
/// path's tree posted as `/srv/<srvname>`, not mounted (srvfs.c).  r9
/// serves the tree itself rather than exec'ing exportfs.
fn srvfs_cli(args: &[String], _stdin: &mut dyn Read, _stdout: &mut dyn Write) -> Result<(), String> {
    let (child, args) = postmount::split_child(args);
    let usage = "usage: srvfs [-dR] [-p perm] [-P patternfile] [-e exportfs] srvname path";
    let o = Opts::parse(args, "pPe", "dR").map_err(|e| format!("srvfs: {e}\n{usage}"))?;
    let [srvname, path] = o.operands.as_slice() else { return Err(usage.into()) };
    let mut fs = crate::srvfs::HostFs::new(path);
    match child {
        Some(child) => postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs)),
        None => {
            let post = srvfs_post(srvname, o.value('p'))?;
            postmount::start_tool(&post, "srvfs", crate::canonical, args)
        }
    }
    .map_err(|e| format!("srvfs: {e}"))
}

/// srvfs.c's posting: `create(OWRITE, perm)`, closed, so the entry
/// stays; `perm` is `-p`'s octal, 0600 by default.
pub fn srvfs_post(srvname: &str, perm: Option<&str>) -> Result<postmount::Post, String> {
    let perm = match perm {
        Some(p) => u32::from_str_radix(p, 8).map_err(|_| format!("srvfs: bad perm {p}"))?,
        None => 0o600,
    };
    Ok(postmount::Post::new(Some(srvname), None, postmount::MREPL)
        .posting(postmount::Posting::Lasting(perm)))
}

fn pipefile_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let mut serve = false;
    let mut words = Vec::new();
    for argument in args {
        if argument == "-i" {
            serve = true;
        } else {
            words.push(argument.clone());
        }
    }
    let command = words.join(" ");
    if command.is_empty() {
        return Err("usage: pipefile [-i] command [argument ...]".into());
    }
    if serve {
        let mut fs = crate::pipefs::PipeFs::new(command);
        serve_fs(&mut fs, stdin, stdout)
    } else {
        crate::stub::pipefile(&command, stdin, stdout)
    }
}

fn serve_fs<H: r9_9p::Handler>(
    handler: &mut H,
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    serve(handler, stdin, stdout)
}

/// archfs.c: `/mnt/arch` unless `-m`, the `-a`/`-b`/`-c` flags (none
/// is `MREPL`), never posted.
pub fn archfs_post(o: &Opts) -> postmount::Post {
    let mut flags = postmount::MREPL;
    if o.has('a') {
        flags |= postmount::MAFTER;
    }
    if o.has('b') {
        flags |= postmount::MBEFORE;
    }
    if o.has('c') {
        flags |= postmount::MCREATE;
    }
    postmount::Post::new(None, Some(o.value('m').unwrap_or("/mnt/arch")), flags)
}

/// `archfs [-abcC] [-m mtpt] archfile`.
fn archfs_cli(args: &[String], _stdin: &mut dyn Read, _stdout: &mut dyn Write) -> Result<(), String> {
    let (child, args) = postmount::split_child(args);
    let usage = "usage: archfs [-abcC] [-m mtpt] archfile";
    let o = Opts::parse(args, "m", "abcCD").map_err(|e| format!("archfs: {e}\n{usage}"))?;
    let [path] = o.operands.as_slice() else { return Err(usage.into()) };
    let tree = crate::archfs::open(Path::new(path))?;
    let mut fs = archivetools::TreeFs::new(tree, "archfs");
    match child {
        Some(child) => postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs)),
        None => postmount::start_tool(&archfs_post(&o), "archfs", crate::canonical, args),
    }
    .map_err(|e| format!("archfs: {e}"))
}

fn lnfs_cli(args: &[String], stdout: &mut dyn Write, pack: bool) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: lnfs directory")?;
    let count = if pack { crate::lnfs::pack(Path::new(path))? } else { crate::lnfs::unpack(Path::new(path))? };
    writeln!(stdout, "{count} names").map_err(|error| format!("lnfs: {error}"))
}

/// wikifs's fs.c: `/mnt/wiki` unless `-m` (`-M` mounts nothing),
/// `MREPL|MCREATE`, posted with `-s`.
pub fn wikifs_post(o: &Opts) -> postmount::Post {
    let mtpt = if o.has('M') { None } else { Some(o.value('m').unwrap_or("/mnt/wiki")) };
    postmount::Post::new(o.value('s'), mtpt, postmount::MREPL | postmount::MCREATE)
}

/// `wikifs [-DM] [-a addr]... [-m mtpt] [-p perm] [-s service] dir`.
fn wikifs_cli(args: &[String], _stdin: &mut dyn Read, _stdout: &mut dyn Write) -> Result<(), String> {
    let (child, args) = postmount::split_child(args);
    let usage = "usage: wikifs [-D] [-a addr]... [-m mtpt] [-p perm] [-s service] dir";
    let o = Opts::parse(args, "ampsd", "DM").map_err(|e| format!("wikifs: {e}\n{usage}"))?;
    let dir = match (o.operands.as_slice(), o.value('d')) {
        ([dir], _) => dir.clone(),
        ([], Some(dir)) => dir.to_string(),
        _ => return Err(usage.into()),
    };
    let mut wiki = crate::wikifs::Wiki::new();
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .map_err(|error| format!("wikifs: {dir}: {error}"))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("wikifs: {error}"))?;
    files.sort_by_key(|entry| entry.file_name());
    for file in files {
        let name = file.file_name().to_string_lossy().into_owned();
        if let Ok(data) = std::fs::read(file.path()) {
            wiki.commit(&name, data);
        }
    }
    let mut fs = crate::wikifs::WikiFs::new(wiki);
    match child {
        Some(child) => postmount::serve_child(&child, |conn| r9_9p::serve(conn, &mut fs)),
        None => postmount::start_tool(&wikifs_post(&o), "wikifs", crate::canonical, args),
    }
    .map_err(|e| format!("wikifs: {e}"))
}

fn history_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let mut dump = "/dump".to_string();
    let mut path = None;
    let mut at = 0;
    while at < args.len() {
        if args[at] == "-d" {
            at += 1;
            dump = args.get(at).ok_or("history: -d needs a directory")?.clone();
        } else {
            path = Some(args[at].clone());
        }
        at += 1;
    }
    let history = crate::history::History::new(&dump);
    match path {
        Some(path) => {
            let versions = history.versions(&path)?;
            for snapshot in versions.iter().rev() {
                writeln!(stdout, "{}\t{}", snapshot.name, path)
                    .map_err(|error| format!("history: {error}"))?;
            }
        }
        None => {
            for snapshot in history.snapshots()? {
                writeln!(stdout, "{}", snapshot.name).map_err(|error| format!("history: {error}"))?;
            }
        }
    }
    Ok(())
}

fn updatedb_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let mut path = None;
    let mut out = None;
    for argument in args {
        if argument.starts_with('-') {
            continue;
        }
        if path.is_none() {
            path = Some(argument.clone());
        } else {
            out = Some(argument.clone());
        }
    }
    let path = path.ok_or("usage: updatedb directory [database]")?;
    let db = crate::replica::updatedb(Path::new(&path))?;
    let bytes = db.to_bytes();
    match out {
        Some(out) => std::fs::write(&out, bytes).map_err(|error| format!("updatedb: {out}: {error}")),
        None => stdout.write_all(&bytes).map_err(|error| format!("updatedb: {error}")),
    }
}

fn applychanges_cli(args: &[String]) -> Result<(), String> {
    let operands: Vec<&String> = args.iter().filter(|argument| !argument.starts_with('-')).collect();
    if operands.len() != 3 {
        return Err("usage: applychanges database source destination".into());
    }
    let db = crate::replica::Db::read(&read_file(operands[0])?)?;
    crate::replica::applychanges(&db, Path::new(operands[1]), Path::new(operands[2]))?;
    Ok(())
}

fn applylog_cli(args: &[String]) -> Result<(), String> {
    let operands: Vec<&String> = args.iter().filter(|argument| !argument.starts_with('-')).collect();
    if operands.len() != 2 {
        return Err("usage: applylog log directory".into());
    }
    crate::replica::applylog(&read_file(operands[0])?, Path::new(operands[1]))
}

fn compactdb_cli(args: &[String], stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: compactdb database")?;
    let bytes = crate::replica::compactdb(&read_file(path)?)?;
    stdout.write_all(&bytes).map_err(|error| format!("compactdb: {error}"))
}

fn serve<H: r9_9p::Handler>(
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
    use r9_9p::postmount::{MAFTER, MBEFORE, MCREATE, MREPL, Post};

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn the_disk_servers_post_their_donor_names_and_take_s_for_stdio() {
        let d = disk_args(&args(&[]), "dos", "f", ":rvps").unwrap();
        assert_eq!(d, DiskArgs { stdio: false, device: None, srvname: "dos".into() });
        let d = disk_args(&args(&["-s", "-f", "img"]), "9660", "cf", "9Jrsv").unwrap();
        assert_eq!(d, DiskArgs { stdio: true, device: Some("img".into()), srvname: "9660".into() });
        let d = disk_args(&args(&["-r", "mine"]), "ext2", "fgp", "Dvsr").unwrap();
        assert_eq!(d.srvname, "mine");
        assert!(disk_args(&args(&["a", "b"]), "dos", "f", "s").is_err());
        assert!(disk_args(&args(&["-z"]), "dos", "f", "s").is_err());
    }

    #[test]
    fn srvfs_leaves_its_entry_at_the_perm_asked() {
        use r9_9p::postmount::Posting;
        let post = srvfs_post("x", None).unwrap();
        assert_eq!(post, Post::new(Some("x"), None, MREPL).posting(Posting::Lasting(0o600)));
        assert_eq!(srvfs_post("x", Some("666")).unwrap().posting, Posting::Lasting(0o666));
        assert!(srvfs_post("x", Some("9")).is_err());
    }

    #[test]
    fn the_mounting_servers_pick_the_donor_mount_points_and_flags() {
        let o = Opts::parse(&args(&["img"]), "dmps", "Dr").unwrap();
        assert_eq!(partfs_post(&o), Post::new(None, Some("/dev"), MBEFORE));
        let o = Opts::parse(&args(&["-s", "p", "-m", "/n/p", "img"]), "dmps", "Dr").unwrap();
        assert_eq!(partfs_post(&o), Post::new(Some("p"), Some("/n/p"), MBEFORE));
        let o = Opts::parse(&args(&["a.tar"]), "m", "abcCD").unwrap();
        assert_eq!(archfs_post(&o), Post::new(None, Some("/mnt/arch"), MREPL));
        let o = Opts::parse(&args(&["-ac", "a.tar"]), "m", "abcCD").unwrap();
        assert_eq!(archfs_post(&o), Post::new(None, Some("/mnt/arch"), MAFTER | MCREATE));
        let o = Opts::parse(&args(&["dir"]), "ampsd", "DM").unwrap();
        assert_eq!(wikifs_post(&o), Post::new(None, Some("/mnt/wiki"), MREPL | MCREATE));
        let o = Opts::parse(&args(&["-M", "-s", "wiki", "dir"]), "ampsd", "DM").unwrap();
        assert_eq!(wikifs_post(&o), Post::new(Some("wiki"), None, MREPL | MCREATE));
    }

    fn version_and_attach(aname: &str) -> Vec<u8> {
        use r9_9p::Msg;
        let mut input = Vec::new();
        for m in [
            Msg::Tversion { tag: 0xffff, msize: 8192, version: b"9P2000".to_vec() },
            Msg::Tattach { tag: 1, fid: 0, afid: !0, uname: b"u".to_vec(), aname: aname.as_bytes().to_vec() },
        ] {
            r9_9p::write_message(&mut input, &m.to_vec().unwrap()).unwrap();
        }
        input
    }

    fn replies(mut out: &[u8]) -> Vec<r9_9p::Msg> {
        let mut msgs = Vec::new();
        while let Some(bytes) = r9_9p::read_message(&mut out, 1 << 16).unwrap() {
            msgs.push(r9_9p::Msg::decode(&bytes).unwrap().0);
        }
        msgs
    }

    #[test]
    fn dossrv_s_serves_stdio_and_opens_the_attach_names_device() {
        let dir = std::env::temp_dir().join(format!("fstools-dev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("fat.img");
        std::fs::write(&img, crate::fat::format(crate::fat::FatKind::Fat16, 16_384).unwrap()).unwrap();
        let input = version_and_attach(img.to_str().unwrap());
        let mut out = Vec::new();
        dos_serve_cli(&args(&["-s"]), &mut input.as_slice(), &mut out).unwrap();
        let msgs = replies(&out);
        assert!(matches!(msgs[1], r9_9p::Msg::Rattach { .. }), "{msgs:?}");
        let input = version_and_attach("");
        let mut out = Vec::new();
        let device = img.to_str().unwrap();
        dos_serve_cli(&args(&["-s", "-f", device]), &mut input.as_slice(), &mut out).unwrap();
        assert!(matches!(replies(&out)[1], r9_9p::Msg::Rattach { .. }));
        let input = version_and_attach("/no/such/image");
        let mut out = Vec::new();
        dos_serve_cli(&args(&["-s"]), &mut input.as_slice(), &mut out).unwrap();
        let msgs = replies(&out);
        assert!(matches!(msgs[0], r9_9p::Msg::Rversion { .. }), "{msgs:?}");
        assert!(matches!(msgs[1], r9_9p::Msg::Rerror { .. }), "{msgs:?}");
        let input = version_and_attach("");
        let mut out = Vec::new();
        dos_serve_cli(&args(&["-s"]), &mut input.as_slice(), &mut out).unwrap();
        let msgs = replies(&out);
        let r9_9p::Msg::Rerror { ename, .. } = &msgs[1] else { panic!("{msgs:?}") };
        assert!(String::from_utf8_lossy(ename).contains("no device"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_s_the_host_refuses_to_post_rather_than_read_stdin() {
        let err = dos_serve_cli(&args(&[]), &mut io::empty(), &mut Vec::new()).unwrap_err();
        assert!(err.contains("-i") || err.contains("r9"), "{err}");
    }
}
