//! The `tar` command, after Harvey's `tar.c`: `tar {crtx}[PRTfgikmpsuvz]
//! [archive] [file1 file2...]`.
//!
//! The key letters are the first argument's (a `-` among them is taken and
//! ignored); `f`, `g` and `u` each take the next argument in turn.  A
//! member is created with its archived permission bits (a directory's with
//! 0700 added), and `T` then sends its mtime and mode by `fwstat`.  Names
//! are made relative unless `R`: a leading `/` becomes `./`, a leading `#`
//! `./#`.  Where this differs from the donor: a name with a `..` element
//! is refused rather than extracted, `z` is gzip only, an archive is read
//! and written whole, `p`/`P`/`s`/`i` are taken but change nothing (the
//! writer is always ustar, the reader neither resyncs nor retries), and a
//! member that cannot be made is reported and makes the exit status 1.

use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{gzip, tar};

const USAGE: &str = "usage: tar {crtx}[PRTfgikmpsuvz] [archive] [file1 file2...]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    Replace,
    Toc,
    Xtract,
}

/// The donor's flags.
#[derive(Debug)]
struct Keys {
    verb: Option<Verb>,
    docreate: bool,
    archive: Option<String>,
    aruid: u32,
    argid: u32,
    keepexisting: bool,
    settime: bool,
    relative: bool,
    verbose: bool,
    docompress: bool,
}

/// `strtoul(s, 0, 0)`: decimal, `0x` hex or `0` octal, leading digits only.
fn strtoul(text: &str) -> u32 {
    let (digits, radix) =
        if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
            (hex, 16)
        } else if text.len() > 1 && text.starts_with('0') {
            (&text[1..], 8)
        } else {
            (text, 10)
        };
    let end = digits.find(|c: char| !c.is_digit(radix)).unwrap_or(digits.len());
    u32::from_str_radix(&digits[..end], radix).unwrap_or(if end == 0 { 0 } else { u32::MAX })
}

/// TARGBEGIN: the key letters of the first argument; the operands left.
fn parse(args: &[String], stderr: &mut dyn Write) -> Result<(Keys, Vec<String>), String> {
    let mut keys = Keys {
        verb: None,
        docreate: false,
        archive: None,
        aruid: 0,
        argid: 0,
        keepexisting: false,
        settime: false,
        relative: true,
        verbose: false,
        docompress: false,
    };
    let Some(letters) = args.first() else {
        return Err(USAGE.into());
    };
    let mut rest = args[1..].iter();
    let mut earg = || rest.next().cloned().ok_or_else(|| USAGE.to_string());
    let mut errflg = false;
    for letter in letters.chars() {
        match letter {
            'c' => {
                keys.docreate = true;
                keys.verb = Some(Verb::Replace);
            }
            'f' => keys.archive = Some(earg()?),
            'g' => keys.argid = strtoul(&earg()?),
            'u' => keys.aruid = strtoul(&earg()?),
            'k' => keys.keepexisting = true,
            'm' => keys.settime = false,
            'r' => keys.verb = Some(Verb::Replace),
            'R' => keys.relative = false,
            't' => keys.verb = Some(Verb::Toc),
            'T' => keys.settime = true,
            'v' => keys.verbose = true,
            'x' => keys.verb = Some(Verb::Xtract),
            'z' => keys.docompress = true,
            'i' | 'p' | 'P' | 's' | '-' => {}
            other => {
                let _ = writeln!(stderr, "tar: unknown letter {other}");
                errflg = true;
            }
        }
    }
    if errflg || keys.verb.is_none() {
        return Err(USAGE.into());
    }
    Ok((keys, rest.cloned().collect()))
}

pub(crate) fn run(
    args: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let (keys, files) = parse(args, stderr)?;
    match keys.verb.expect("parse names a verb") {
        Verb::Replace => replace(&keys, &files, stdout, stderr),
        Verb::Toc | Verb::Xtract => extract(&keys, &files, stdin, stdout, stderr),
    }
}

fn replace(
    keys: &Keys,
    files: &[String],
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let mut entries = Vec::new();
    if let (Some(path), false) = (&keys.archive, keys.docreate) {
        if keys.docompress {
            return Err("tar: cannot update compressed archive".into());
        }
        let old =
            fs::read(path).map_err(|error| format!("tar: can't open archive {path}: {error}"))?;
        entries = tar::entries(&old)?;
    }
    for file in files {
        let name = cleanname(file);
        if name == ".." || name.starts_with("../") {
            let _ = writeln!(stderr, "tar: name starting with .. is a bad idea");
        }
        addtoar(keys, Path::new(&name), &name, &mut entries, stderr);
    }
    let mut data = tar::pack(&entries);
    if keys.docompress {
        data = gzip::encode(&data, None);
    }
    match &keys.archive {
        Some(path) => fs::write(path, data).map_err(|error| format!("tar: {path}: {error}")),
        None => stdout.write_all(&data).map_err(|error| format!("tar: {error}")),
    }
}

fn addtoar(
    keys: &Keys,
    path: &Path,
    name: &str,
    out: &mut Vec<tar::Entry>,
    stderr: &mut dyn Write,
) {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(error) => {
            let _ = writeln!(stderr, "tar: can't open {name}: {error}");
            return;
        }
    };
    let entry = tar::Entry {
        path: name.to_string(),
        mode: permission_bits(&meta),
        uid: keys.aruid,
        gid: keys.argid,
        mtime: seconds(meta.modified().ok()),
        ..tar::Entry::default()
    };
    if meta.is_dir() {
        out.push(tar::Entry { kind: tar::Kind::Dir, ..entry });
        let mut children: Vec<_> = match fs::read_dir(path) {
            Ok(children) => children.filter_map(Result::ok).collect(),
            Err(error) => {
                let _ = writeln!(stderr, "tar: dirreadall {name}: {error}");
                return;
            }
        };
        children.sort_by_key(|child| child.file_name());
        for child in children {
            let child_name =
                format!("{}/{}", name.trim_end_matches('/'), child.file_name().to_string_lossy());
            addtoar(keys, &child.path(), &child_name, out, stderr);
        }
    } else {
        match fs::read(path) {
            Ok(data) => {
                out.push(tar::Entry { kind: tar::Kind::File, data, ..entry });
                if keys.verbose {
                    let _ = writeln!(stderr, "{name}");
                }
            }
            Err(error) => {
                let _ = writeln!(stderr, "tar: can't open {name}: {error}");
            }
        }
    }
}

/// `dir->mode & 0777`, from the mode word r9's stat gives or a host's.
fn permission_bits(meta: &Metadata) -> u32 {
    #[cfg(target_os = "r9")]
    use std::os::r9::fs::PermissionsExt;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(any(unix, target_os = "r9"))]
    {
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(any(unix, target_os = "r9")))]
    {
        if meta.is_dir() { 0o755 } else { 0o644 }
    }
}

fn seconds(time: Option<SystemTime>) -> u64 {
    time.and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |since| since.as_secs())
}

fn extract(
    keys: &Keys,
    files: &[String],
    stdin: &mut dyn Read,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let mut data = match &keys.archive {
        Some(path) => fs::read(path).map_err(|error| format!("tar: can't open {path}: {error}"))?,
        None => {
            let mut data = Vec::new();
            stdin.read_to_end(&mut data).map_err(|error| format!("tar: {error}"))?;
            data
        }
    };
    if keys.docompress {
        data = gzip::decode(&data)?;
    }
    let mut failed = false;
    for entry in tar::entries(&data)? {
        if !matches(&entry.path, files) {
            continue;
        }
        let dir = entry.kind == tar::Kind::Dir;
        let mut mode = entry.mode & 0o777;
        if dir {
            mode |= DMDIR | 0o700;
        }
        let fname = if keys.relative { relative(&entry.path) } else { entry.path.clone() };
        if keys.verb == Some(Verb::Xtract) {
            if let Err(error) = extract1(keys, &entry, &fname, mode, stderr) {
                let _ = writeln!(stderr, "tar: {error}");
                failed = true;
            }
        } else if keys.verbose {
            let size = if entry.kind == tar::Kind::File { entry.data.len() } else { 0 };
            let (date, year) = ctime(entry.mtime);
            writeln!(stdout, "{} {size:8} {date} {year:<4} {fname}", dirmode(mode))
                .map_err(|error| format!("tar: {error}"))?;
        } else {
            writeln!(stdout, "{fname}").map_err(|error| format!("tar: {error}"))?;
        }
    }
    if failed { Err("tar: some members not extracted".into()) } else { Ok(()) }
}

const DMDIR: u32 = 0x8000_0000;
const DMAPPEND: u32 = 0x4000_0000;
const DMEXCL: u32 = 0x2000_0000;

/// `extract1`'s fiddle: an absolute name or a device name made relative.
fn relative(name: &str) -> String {
    if name.starts_with('/') || name.starts_with('#') {
        format!("./{}", name.trim_start_matches('/'))
    } else {
        name.to_string()
    }
}

/// The donor's `match`: no operands selects all, otherwise an operand
/// that is the name or one of its leading directories.
fn matches(name: &str, files: &[String]) -> bool {
    if files.is_empty() {
        return true;
    }
    let name = cleanname(name);
    files.iter().any(|file| {
        let prefix = cleanname(file);
        name.strip_prefix(prefix.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Plan 9's `cleanname`, lexically.
fn cleanname(name: &str) -> String {
    let rooted = name.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            ".." if rooted => {}
            other => parts.push(other),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".into(),
        (false, false) => joined,
    }
}

fn extract1(
    keys: &Keys,
    entry: &tar::Entry,
    fname: &str,
    mode: u32,
    stderr: &mut dyn Write,
) -> Result<(), String> {
    let fname = cleanname(fname);
    match entry.kind {
        tar::Kind::Symlink | tar::Kind::Hardlink => {
            return Err(format!("can't make (sym)link {fname}"));
        }
        tar::Kind::File | tar::Kind::Dir => {}
    }
    if fname.split('/').any(|part| part == "..") {
        return Err(format!("refusing unsafe path {}", entry.path));
    }
    let path = Path::new(&fname);
    check_no_symlinks_in_path(path)?;
    if keys.keepexisting && fs::symlink_metadata(path).is_ok() {
        return Ok(());
    }
    let dir = entry.kind == tar::Kind::Dir;
    let made = match create(path, dir, mode, &entry.data) {
        Err(_) if mkpdirs(path) => create(path, dir, mode, &entry.data),
        other => other,
    };
    let file = match made {
        Ok(file) => file,
        // A directory that is there already is no error, and takes no `T`.
        Err(_) if dir && path.is_dir() => return Ok(()),
        Err(error) => return Err(format!("can't create {fname}: {error}")),
    };
    if keys.verbose {
        let _ = writeln!(stderr, "{fname}");
    }
    if keys.settime {
        // wrmeta: errors ignored, as the donor's dirfwstat's are.
        let _ = wrmeta(&file, entry.mtime, mode);
    }
    Ok(())
}

/// `create(fname, rw, mode)`: a file written, a directory made; the
/// descriptor kept for `T`.
fn create(path: &Path, dir: bool, mode: u32, data: &[u8]) -> std::io::Result<File> {
    #[cfg(target_os = "r9")]
    use std::os::r9::fs::{DirBuilderExt, OpenOptionsExt};
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    if dir {
        let mut builder = DirBuilder::new();
        #[cfg(any(unix, target_os = "r9"))]
        builder.mode(mode & 0o777);
        builder.create(path)?;
        return File::open(path);
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(any(unix, target_os = "r9"))]
    options.mode(mode & 0o777);
    let mut file = options.open(path)?;
    file.write_all(data)?;
    Ok(file)
}

/// The donor's `mkpdirs`: every missing parent, 0777; false when one
/// could not be made.
fn mkpdirs(path: &Path) -> bool {
    path.parent()
        .is_none_or(|parent| parent.as_os_str().is_empty() || fs::create_dir_all(parent).is_ok())
}

/// `wrmeta`: the mtime and the mode by `fwstat`.
fn wrmeta(file: &File, mtime: u64, mode: u32) -> std::io::Result<()> {
    #[cfg(target_os = "r9")]
    use std::os::r9::fs::PermissionsExt;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let mtime = u32::try_from(mtime).unwrap_or(u32::MAX - 1);
    file.set_modified(UNIX_EPOCH + Duration::from_secs(mtime.into()))?;
    #[cfg(target_os = "r9")]
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    #[cfg(unix)]
    file.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
    #[cfg(not(any(unix, target_os = "r9")))]
    let _ = mode;
    Ok(())
}

fn check_no_symlinks_in_path(path: &Path) -> Result<(), String> {
    let mut current = std::path::PathBuf::new();
    if let Some(parent) = path.parent() {
        for component in parent.components() {
            current.push(component);
            if fs::symlink_metadata(&current).is_ok_and(|meta| meta.file_type().is_symlink()) {
                return Err(format!("refusing to write through symlink {}", current.display()));
            }
        }
    }
    Ok(())
}

/// `%M`: dirmodefmt.
fn dirmode(mode: u32) -> String {
    let kind = if mode & DMDIR != 0 {
        'd'
    } else if mode & DMAPPEND != 0 {
        'a'
    } else {
        '-'
    };
    let mut out = String::from(kind);
    out.push(if mode & DMEXCL != 0 { 'l' } else { '-' });
    for shift in [6, 3, 0] {
        let bits = (mode >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// `ctime(mtime)+4` to 12 columns and its year: `Jan 02 15:04` and
/// `2006`, in GMT (r9 has no time zone yet).
fn ctime(mtime: u64) -> (String, String) {
    const MONTHS: [&str; 12] =
        ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = (mtime / 86_400) as i64;
    let rem = mtime % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    let date =
        format!("{} {day:02} {:02}:{:02}", MONTHS[(month - 1) as usize], rem / 3600, rem / 60 % 60);
    (date, year.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// The extract tests change the working directory; one at a time.
    static CWD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn scratch(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("r9-archivetools-tarcmd-{}-{label}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn tar_in(args: &[&str], input: &[u8]) -> (Result<(), String>, Vec<u8>, String) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let result = run(&strings(args), &mut &input[..], &mut out, &mut err);
        (result, out, String::from_utf8_lossy(&err).into_owned())
    }

    #[cfg(unix)]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_donors_key_letters_parse_and_unknown_ones_are_refused() {
        let (keys, files) = parse(&strings(&["xTRkvzf", "a.tgz", "d/f"]), &mut Vec::new()).unwrap();
        assert_eq!(keys.verb, Some(Verb::Xtract));
        assert!(keys.settime && !keys.relative && keys.keepexisting && keys.verbose);
        assert!(keys.docompress);
        assert_eq!((keys.archive.as_deref(), files), (Some("a.tgz"), strings(&["d/f"])));
        let (keys, files) =
            parse(&strings(&["cgufpPsim-", "0x10", "010", "out", "x"]), &mut Vec::new()).unwrap();
        assert_eq!((keys.argid, keys.aruid, keys.archive.as_deref()), (16, 8, Some("out")));
        assert!(keys.docreate && !keys.settime);
        assert_eq!(files, strings(&["x"]));
        assert_eq!(parse(&strings(&["r"]), &mut Vec::new()).unwrap().0.verb, Some(Verb::Replace));
        let mut err = Vec::new();
        assert_eq!(parse(&strings(&["xq"]), &mut err).unwrap_err(), USAGE);
        assert_eq!(String::from_utf8_lossy(&err), "tar: unknown letter q\n");
        assert_eq!(parse(&strings(&["v"]), &mut Vec::new()).unwrap_err(), USAGE);
        assert_eq!(parse(&strings(&["xf"]), &mut Vec::new()).unwrap_err(), USAGE);
    }

    #[test]
    fn names_select_by_whole_elements_and_absolute_names_go_relative() {
        assert!(matches("a/b", &strings(&["a"])));
        assert!(matches("./a/b", &strings(&["a/"])));
        assert!(!matches("ab/c", &strings(&["a"])));
        assert!(matches("anything", &[]));
        assert_eq!(relative("/abs/f"), "./abs/f");
        assert_eq!(relative("#c/cons"), "./#c/cons");
        assert_eq!(relative("rel"), "rel");
        assert_eq!(cleanname("./abs//f/"), "abs/f");
        assert_eq!(cleanname("a/../../b"), "../b");
        assert_eq!(cleanname("/../x"), "/x");
    }

    #[test]
    fn a_verbose_table_is_the_donors() {
        assert_eq!(dirmode(DMDIR | 0o755), "d-rwxr-xr-x");
        assert_eq!(dirmode(DMAPPEND | DMEXCL | 0o640), "alrw-r-----");
        assert_eq!(ctime(0), ("Jan 01 00:00".into(), "1970".into()));
        assert_eq!(ctime(1_000_000_000), ("Sep 09 01:46".into(), "2001".into()));
        let volume = tar::pack(&[
            tar::Entry {
                path: "d".into(),
                mode: 0o755,
                kind: tar::Kind::Dir,
                ..Default::default()
            },
            tar::Entry {
                path: "d/x".into(),
                mode: 0o755,
                mtime: 1_000_000_000,
                data: b"#!/bin/rc\n".to_vec(),
                ..Default::default()
            },
        ]);
        let (result, out, _) = tar_in(&["tv"], &volume);
        result.unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "d-rwxr-xr-x        0 Jan 01 00:00 1970 d/\n\
             --rwxr-xr-x       10 Sep 09 01:46 2001 d/x\n"
        );
        let (_, out, _) = tar_in(&["t", "d/x"], &volume);
        assert_eq!(out, b"d/x\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_round_trip_keeps_modes_and_t_sets_mtimes() {
        let dir = scratch("roundtrip");
        let src = dir.join("src");
        fs::create_dir_all(src.join("bin")).unwrap();
        fs::write(src.join("bin/x"), b"#!/bin/rc\necho x\n").unwrap();
        fs::write(src.join("f"), b"plain").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(src.join("bin/x"), fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(src.join("f"), fs::Permissions::from_mode(0o640)).unwrap();
        }
        let when = UNIX_EPOCH + Duration::from_secs(1_000_000);
        File::options().write(true).open(src.join("bin/x")).unwrap().set_modified(when).unwrap();
        let archive = dir.join("a.tar");
        let _cwd = CWD.lock().unwrap();
        let here = std::env::current_dir().unwrap();
        let (result, _, _) = tar_in(
            &[
                "cf",
                archive.to_str().unwrap(),
                src.join("bin").to_str().unwrap(),
                src.join("f").to_str().unwrap(),
            ],
            b"",
        );
        result.unwrap();
        let entries = tar::entries(&fs::read(&archive).unwrap()).unwrap();
        let x = entries.iter().find(|entry| entry.path.ends_with("bin/x")).unwrap();
        assert_eq!((x.mode, x.mtime), (0o755, 1_000_000));

        // Absolute names extract under the current directory, modes and all.
        let out = dir.join("out");
        fs::create_dir(&out).unwrap();
        std::env::set_current_dir(&out).unwrap();
        let (result, _, err) = tar_in(&["xTf", archive.to_str().unwrap()], b"");
        std::env::set_current_dir(&here).unwrap();
        result.unwrap();
        assert_eq!(err, "");
        let extracted = out.join(src.strip_prefix("/").unwrap());
        assert_eq!(fs::read(extracted.join("f")).unwrap(), b"plain");
        assert_eq!(mode_of(&extracted.join("bin/x")), 0o755);
        assert_eq!(mode_of(&extracted.join("f")), 0o640);
        assert_eq!(fs::metadata(extracted.join("bin/x")).unwrap().modified().unwrap(), when);
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn keep_existing_replace_and_unsafe_names() {
        let dir = scratch("keep");
        let volume = tar::pack(&[
            tar::Entry {
                path: "k".into(),
                mode: 0o644,
                data: b"new".to_vec(),
                ..Default::default()
            },
            tar::Entry {
                path: "../evil".into(),
                mode: 0o644,
                data: b"x".to_vec(),
                ..Default::default()
            },
            tar::Entry {
                path: "l".into(),
                kind: tar::Kind::Symlink,
                link: "k".into(),
                ..Default::default()
            },
        ]);
        let archive = dir.join("a.tar");
        fs::write(&archive, &volume).unwrap();
        let out = dir.join("out");
        fs::create_dir(&out).unwrap();
        fs::write(out.join("k"), b"old").unwrap();
        let _cwd = CWD.lock().unwrap();
        let here = std::env::current_dir().unwrap();
        std::env::set_current_dir(&out).unwrap();
        let (result, _, err) = tar_in(&["xkf", archive.to_str().unwrap()], b"");
        std::env::set_current_dir(&here).unwrap();
        assert!(result.is_err());
        assert!(err.contains("refusing unsafe path ../evil"), "{err}");
        assert!(err.contains("can't make (sym)link l"), "{err}");
        assert_eq!(fs::read(out.join("k")).unwrap(), b"old");
        assert!(!dir.join("evil").exists());

        // r appends to the archive that is there.
        fs::write(dir.join("more"), b"more").unwrap();
        let (result, _, _) =
            tar_in(&["rf", archive.to_str().unwrap(), dir.join("more").to_str().unwrap()], b"");
        result.unwrap();
        let entries = tar::entries(&fs::read(&archive).unwrap()).unwrap();
        assert_eq!(entries.len(), 4);
        assert!(entries[3].path.ends_with("more"));
        let _ = fs::remove_dir_all(&dir);
    }
}
