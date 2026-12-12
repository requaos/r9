//! The multi-call command implementations: parsing, host files and the
//! 9P serve loop.

#![allow(dead_code)]

use std::io::{self, Read, Write};
use std::path::Path;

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
        "9660srv" | "cdfs" => iso_serve_cli(args, stdin, stdout),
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

fn partfs_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let mut sector = 512usize;
    let mut path = None;
    let mut at = 0;
    while at < args.len() {
        if args[at] == "-s" {
            at += 1;
            sector = args.get(at).ok_or("partfs: -s needs a size")?.parse().map_err(|_| "partfs: bad sector size")?;
        } else {
            path = Some(args[at].clone());
        }
        at += 1;
    }
    let path = path.ok_or("usage: partfs [-s sector] image")?;
    let backing = read_file(&path)?;
    let table = crate::prep::Table::read(&backing)?;
    let mut fs = crate::partfs::PartFs::new(backing, sector, &table);
    serve(&mut fs, stdin, stdout)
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

fn iso_serve_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: 9660srv image")?;
    let image = read_file(path)?;
    let entries = crate::iso9660::read(&image)?;
    let mut fs = archivetools::TreeFs::new(archivetools::Tree::from_entries(&entries), "9660srv");
    serve(&mut fs, stdin, stdout)
}

fn dos_serve_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: dossrv image")?;
    let fs = crate::fat::FatFs::open(read_file(path)?)?;
    let mut fs = crate::fat::DosFs::new(fs);
    serve(&mut fs, stdin, stdout)
}

fn ext2_serve_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: ext2srv image")?;
    let fs = crate::ext2::Ext2Fs::open(read_file(path)?)?;
    let mut fs = crate::ext2::Ext2Srv::new(fs);
    serve(&mut fs, stdin, stdout)
}

fn srvfs_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: srvfs directory")?;
    let mut fs = crate::srvfs::HostFs::new(path);
    serve(&mut fs, stdin, stdout)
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

fn archfs_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: archfs archive")?;
    let tree = crate::archfs::open(Path::new(path))?;
    let mut fs = archivetools::TreeFs::new(tree, "archfs");
    serve(&mut fs, stdin, stdout)
}

fn lnfs_cli(args: &[String], stdout: &mut dyn Write, pack: bool) -> Result<(), String> {
    let path = args.iter().find(|argument| !argument.starts_with('-')).ok_or("usage: lnfs directory")?;
    let count = if pack { crate::lnfs::pack(Path::new(path))? } else { crate::lnfs::unpack(Path::new(path))? };
    writeln!(stdout, "{count} names").map_err(|error| format!("lnfs: {error}"))
}

fn wikifs_cli(args: &[String], stdin: &mut dyn Read, stdout: &mut dyn Write) -> Result<(), String> {
    let mut dir = None;
    let mut at = 0;
    while at < args.len() {
        if args[at] == "-d" {
            at += 1;
            dir = Some(args.get(at).ok_or("wikifs: -d needs a directory")?.clone());
        }
        at += 1;
    }
    let mut wiki = crate::wikifs::Wiki::new();
    if let Some(dir) = dir {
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
    }
    let mut fs = crate::wikifs::WikiFs::new(wiki);
    serve(&mut fs, stdin, stdout)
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

fn output_and_operand(args: &[String], usage: &'static str) -> Result<(Option<String>, String), String> {
    let mut path = None;
    let mut operand = None;
    let mut at = 0;
    while at < args.len() {
        if args[at] == "-o" {
            at += 1;
            path = Some(args.get(at).ok_or(usage)?.clone());
        } else if !args[at].starts_with('-') {
            operand = Some(args[at].clone());
        }
        at += 1;
    }
    Ok((path, operand.ok_or(usage)?))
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
