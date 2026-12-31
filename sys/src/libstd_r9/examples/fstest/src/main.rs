//! `fstest` checks `std::fs`, `std::io` and paths over Plan 9 files.
//!
//! Every check is a step in one sequence and names itself:
//! `fstest: ok <name>`.  The first failure ends the program —
//! `fstest: FAIL <name>: <what>`, exit 1 — and `fstest: PASS <n> checks`
//! is the last line.  The gate requires that line with its count, so a
//! check that did not run cannot pass unseen.
//!
//! The legs:
//!
//!   * the 9P tree: `/tmp`, which the gate makes an in-memory 9P file
//!     server (ramfs, run bare — the paqfs chain cannot create in its
//!     own /tmp).  A file created, written, read back, appended to,
//!     seeked in and stat'd; `create_new` refused over it and leaving it
//!     whole; a directory made, its re-making refused; the directory
//!     listed; a directory of 200 files listed across several directory
//!     reads (each entry's length read from its own record); a file past
//!     one 9P message (100 KiB) written, read back and copied; `rename`
//!     refused with the kernel's words; a path with `..` in it
//!     canonicalized; the file and the directory removed, and gone.
//!   * a kernel device: `/dev` (bound from #c) listed and stat'd,
//!     `/dev/pid` read and equal to the process's own pid, its name
//!     asked back by fd2path; `/env` (bound from #e), a kernel device
//!     with create — a file created, written, read back, stat'd and
//!     removed.
//!   * the refusals, with the kind read off the kernel's words: a name
//!     with a NUL in it; no access mode asked for; `File::create` over a
//!     directory; `hard_link` (Plan 9 has none); `read_dir` of a file;
//!     `canonicalize` of a name that is not there — and a directory that
//!     is not empty, whose refusal the kernel words itself.
//!   * `std::io`: the standard streams, locked and unlocked, are the
//!     console (`IsTerminal`) and a file is not; vectored reads and
//!     writes through `IoSlice`s — one buffer a call, as the trait allows.
//!   * paths: `..` through a mount point is the file server's
//!     (`/tmp/..` is ramfs's root, not `/`), so a `..` is resolved only
//!     where the resolved name opens the same file; and a name walked from
//!     a device root loses the device (`#c/pid` is `/pid`).  The working
//!     directory read and changed, a relative name resolved against the new
//!     one; `temp_dir`.
//!
//! No typed line of the gate's contains `=` (rc's own word delimiter;
//! rhello's head says it at length).  The program's own lines may.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{self, IoSlice, IoSliceMut, IsTerminal, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

const ROOT: &str = "/tmp";
const FILE: &str = "/tmp/fstest.txt";
const DIR: &str = "/tmp/fstest.d";
const MISSING: &str = "/tmp/no-such-file";
const RENAMED: &str = "/tmp/fstest.renamed";
const BIG: &str = "/tmp/fstest.big";
const COPY: &str = "/tmp/fstest.copy";
const VEC: &str = "/tmp/fstest.vec";
const FULL: &str = "/tmp/fstest.full";

/// What `create_write` leaves in the file.
const TEXT: &str = "first line\nsecond line\n";

/// What it holds once `append` has written through an append handle.
const WHOLE: &str = "first line\nsecond line\nthird line\n!";

/// The body of the large file: 100 KiB, a byte pattern that repeats
/// every 251 bytes so that a misaligned read cannot pass by accident.
fn body() -> Vec<u8> {
    (0..100 * 1024u32).map(|i| (i % 251) as u8).collect()
}

/// An `io::Result` as a check's outcome.
fn go<T>(r: io::Result<T>) -> Result<T, String> {
    r.map_err(|e| e.to_string())
}

/// `Ok` when `ok`, else the reason.
fn want(ok: bool, reason: impl Display) -> R {
    if ok { Ok(()) } else { Err(reason.to_string()) }
}

/// The entries under `dir`, each with its name, whether it is a directory
/// and whether a file, and its length, by name.  (Plan 9's directories list
/// their own `.`; `read_dir` does not pass it on, as on any other platform.)
fn listing(dir: &str) -> Result<Vec<(String, bool, bool, u64)>, String> {
    let mut out = Vec::new();
    for entry in go(fs::read_dir(dir))? {
        let entry = go(entry)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = go(entry.metadata())?;
        out.push((name, meta.is_dir(), meta.is_file(), meta.len()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// A missing file answers the kernel's own words, with the kind read off
/// them (`io::Error` carries `errstr(2)`'s message).
fn open_missing() -> R {
    let err = match File::open(MISSING) {
        Err(err) => err,
        Ok(file) => {
            drop(file);
            return Err(format!("{MISSING} opened: it does not exist"));
        }
    };
    println!("fstest: open {MISSING}: {err}");
    want(err.kind() == io::ErrorKind::NotFound, format!("kind {:?}, want NotFound", err.kind()))?;
    want(
        err.to_string().contains("does not exist"),
        format!("`{err}` does not carry the kernel's words"),
    )
}

/// A name with a NUL inside it cannot reach the kernel, which takes names
/// NUL-terminated: refused before any call.
fn nul_in_name() -> R {
    let err = match File::open("/tmp/fstest\0.txt") {
        Err(err) => err,
        Ok(file) => {
            drop(file);
            return Err("a name with a NUL in it opened".into());
        }
    };
    println!("fstest: open a name with a NUL in it: {err}");
    want(
        err.kind() == io::ErrorKind::InvalidInput,
        format!("kind {:?}, want InvalidInput", err.kind()),
    )
}

/// `OpenOptions` asks for an access mode, and one that can write where it
/// would create or truncate: the two checks of every platform's.
fn open_no_access() -> R {
    let none = OpenOptions::new().open(MISSING).unwrap_err();
    let truncating = OpenOptions::new().truncate(true).open(MISSING).unwrap_err();
    println!("fstest: open with no access mode: {none}; truncate without writing: {truncating}");
    want(
        none.kind() == io::ErrorKind::InvalidInput
            && truncating.kind() == io::ErrorKind::InvalidInput,
        format!("kinds {:?} and {:?}, want InvalidInput twice", none.kind(), truncating.kind()),
    )
}

/// A volatile backend has no durable sync: it must refuse with Unsupported.
fn ramfs_sync_refused(label: &str, r: io::Result<()>) -> R {
    let err = match r {
        Err(err) => err,
        Ok(()) => return Err(format!("{label} on ramfs succeeded, want Unsupported")),
    };
    let kind = err.kind();
    println!("fstest: {label} on ramfs: {kind:?}");
    want(
        kind == io::ErrorKind::Unsupported,
        format!("{label} kind {kind:?}, want Unsupported (error: {err})"),
    )
}

/// `File::create` is `create(2)`; the write advances the offset, and ramfs
/// refuses both durability barriers explicitly.
fn create_write() -> R {
    let mut file = go(File::create(FILE))?;
    go(file.write_all(TEXT.as_bytes()))?;
    ramfs_sync_refused("sync_all", file.sync_all())?;
    ramfs_sync_refused("sync_data", file.sync_data())?;
    let at = go(file.stream_position())?;
    drop(file);
    want(
        at == TEXT.len() as u64,
        format!("the offset after the write is {at}, want {}", TEXT.len()),
    )
}

fn read_back() -> R {
    let text = go(fs::read_to_string(FILE))?;
    want(text == TEXT, format!("`{text}` came back, want `{TEXT}`"))
}

/// `create` without `truncate` opens a file that exists as it is.
fn create_keeps() -> R {
    let mut file = go(OpenOptions::new().write(true).create(true).open(FILE))?;
    let at = go(file.stream_position())?;
    drop(file);
    let text = go(fs::read_to_string(FILE))?;
    want(
        at == 0 && text == TEXT,
        format!("offset {at}, `{text}`: create without truncate changed the file"),
    )
}

/// `File::create` truncates: a file that exists is opened emptied.
fn create_truncates() -> R {
    let file = go(File::create(FILE))?;
    let len = go(file.metadata())?.len();
    drop(file);
    want(
        len == 0,
        format!("after File::create over a file of {} bytes its length is {len}", TEXT.len()),
    )?;
    go(fs::write(FILE, TEXT))
}

/// r9 has no append open mode: an append handle seeks to the end before
/// each of its writes.  It reads from the start still.
fn append() -> R {
    let mut file = go(OpenOptions::new().read(true).append(true).open(FILE))?;
    let mut head = [0u8; 5];
    let at = go(file.stream_position())?;
    go(file.read_exact(&mut head))?;
    want(
        at == 0 && &head == b"first",
        format!("a fresh append handle reads at {at}: {head:02x?}"),
    )?;
    go(file.write_all(b"third line\n"))?;
    let at = go(file.stream_position())?;
    go(file.write_all(b"!"))?;
    let again = go(file.stream_position())?;
    drop(file);
    want(
        at as usize == TEXT.len() + 11 && again as usize == WHOLE.len(),
        format!(
            "the appended writes left the offset at {at}, then {again}; want {}, then {}",
            TEXT.len() + 11,
            WHOLE.len()
        ),
    )?;
    let text = go(fs::read_to_string(FILE))?;
    want(text == WHOLE, format!("`{text}` came back, want `{WHOLE}`"))
}

/// `seek(2)` through all three bases, and its refusal of a negative offset.
fn seek() -> R {
    let mut file = go(File::open(FILE))?;
    let mut buf = [0u8; 6];
    let whole = WHOLE.as_bytes();
    let at = go(file.seek(SeekFrom::Start(6)))?;
    go(file.read_exact(&mut buf))?;
    want(at == 6 && buf == whole[6..12], format!("SeekFrom::Start(6) read at {at}: {buf:02x?}"))?;
    let at = go(file.seek(SeekFrom::End(-12)))?;
    go(file.read_exact(&mut buf))?;
    want(
        at as usize == whole.len() - 12 && buf == whole[whole.len() - 12..whole.len() - 6],
        format!("SeekFrom::End(-12) read at {at}: {buf:02x?}"),
    )?;
    let at = go(file.seek(SeekFrom::Current(-12)))?;
    go(file.read_exact(&mut buf))?;
    want(
        at as usize == whole.len() - 18 && buf == whole[whole.len() - 18..whole.len() - 12],
        format!("SeekFrom::Current(-12) read at {at}: {buf:02x?}"),
    )?;
    go(file.seek(SeekFrom::Start(0)))?;
    let err = match file.seek(SeekFrom::Current(-1)) {
        Err(err) => err,
        Ok(at) => return Err(format!("seeked to {at}, before the start of the file")),
    };
    println!("fstest: seek before the start: {err}");
    want(
        err.kind() == io::ErrorKind::InvalidInput,
        format!("kind {:?}, want InvalidInput", err.kind()),
    )
}

/// `metadata(2)` from the stat(5) record: the type, the length, the
/// times (the file server's, where the kernel devices say zero) and the
/// permission bits.
fn metadata() -> R {
    let meta = go(fs::metadata(FILE))?;
    want(
        meta.is_file() && !meta.is_dir() && !meta.is_symlink(),
        format!(
            "is_file {} is_dir {} is_symlink {}",
            meta.is_file(),
            meta.is_dir(),
            meta.is_symlink()
        ),
    )?;
    want(meta.len() == WHOLE.len() as u64, format!("len {}, want {}", meta.len(), WHOLE.len()))?;
    let modified = go(meta.modified())?;
    let since = modified.duration_since(SystemTime::UNIX_EPOCH).unwrap_or(Duration::ZERO);
    println!(
        "fstest: {FILE} is a file of {} bytes, modified {} s after the epoch",
        meta.len(),
        since.as_secs()
    );
    // ramfs stamps a file with the guest's clock (#c/time): a date in the
    // 2020s or later, where the kernel devices' records say zero.
    want(
        since >= Duration::from_secs(1_600_000_000),
        format!("mtime {since:?}, want a date of this decade"),
    )
}

/// `create_new` over an existing file is refused by the kernel's own
/// pre-walk (OEXCL), and the file is as it was.
fn create_new() -> R {
    let err = match OpenOptions::new().write(true).create_new(true).open(FILE) {
        Err(err) => err,
        Ok(file) => {
            drop(file);
            return Err("create_new opened a file that exists".into());
        }
    };
    println!("fstest: create_new {FILE}: {err}");
    want(
        err.kind() == io::ErrorKind::AlreadyExists,
        format!("kind {:?}, want AlreadyExists", err.kind()),
    )?;
    want(
        err.to_string().contains("file exists"),
        format!("`{err}` does not carry the kernel's words"),
    )?;
    let text = go(fs::read_to_string(FILE))?;
    want(text == WHOLE, "create_new over an existing file changed it")
}

/// Plan 9 has no links of either kind: `hard_link` is refused here, and a
/// `symlink_metadata` is the file's own.
fn no_links() -> R {
    let err = match fs::hard_link(FILE, "/tmp/fstest.hard") {
        Err(err) => err,
        Ok(()) => return Err("hard_link was accepted".into()),
    };
    println!("fstest: hard_link {FILE}: {err}");
    want(
        err.kind() == io::ErrorKind::Unsupported,
        format!("kind {:?}, want Unsupported", err.kind()),
    )?;
    let len = go(fs::symlink_metadata(FILE))?.len();
    want(len == WHOLE.len() as u64, format!("symlink_metadata says {len} bytes"))
}

/// A directory is a `create(2)` with DMDIR in the permission word, asked
/// for exclusively so that one which exists is refused, not opened.
fn create_dir() -> R {
    go(fs::create_dir(DIR))?;
    let meta = go(fs::metadata(DIR))?;
    want(
        meta.is_dir() && !meta.is_file(),
        format!("is_dir {} is_file {}", meta.is_dir(), meta.is_file()),
    )?;
    let err = match fs::create_dir(DIR) {
        Err(err) => err,
        Ok(()) => return Err("create_dir made a directory that exists".into()),
    };
    println!("fstest: create_dir {DIR} again: {err}");
    want(
        err.kind() == io::ErrorKind::AlreadyExists,
        format!("kind {:?}, want AlreadyExists", err.kind()),
    )
}

/// `File::create` over a directory is the kernel's refusal.
fn create_over_dir() -> R {
    let err = match File::create(DIR) {
        Err(err) => err,
        Ok(file) => {
            drop(file);
            return Err("File::create opened a directory for writing".into());
        }
    };
    println!("fstest: create {DIR}: {err}");
    want(
        err.kind() == io::ErrorKind::IsADirectory,
        format!("kind {:?}, want IsADirectory", err.kind()),
    )
}

/// Check that a nonempty directory survives the refused removal, regardless
/// of how the mount device translates the server error.
fn remove_not_empty() -> R {
    go(fs::create_dir(FULL))?;
    go(fs::write(format!("{FULL}/x"), b"x"))?;
    let err = match fs::remove_dir(FULL) {
        Err(err) => err,
        Ok(()) => return Err("remove_dir removed a directory that holds a file".into()),
    };
    println!("fstest: remove_dir {FULL}: {err}");
    let stays = go(fs::metadata(FULL))?.is_dir();
    go(fs::remove_file(format!("{FULL}/x")))?;
    go(fs::remove_dir(FULL))?;
    want(stays, "the refused removal took the directory")
}

/// `read_dir` of a file is refused as such, before its bytes are taken for
/// records; of a name that is not there, as missing.
fn readdir_of_file() -> R {
    let err = match fs::read_dir("/dev/pid") {
        Err(err) => err,
        Ok(_) => return Err("read_dir accepted a file".into()),
    };
    println!("fstest: read_dir /dev/pid: {err}");
    want(
        err.kind() == io::ErrorKind::NotADirectory,
        format!("kind {:?}, want NotADirectory", err.kind()),
    )?;
    let err = fs::read_dir(MISSING).unwrap_err();
    want(
        err.kind() == io::ErrorKind::NotFound,
        format!("read_dir {MISSING}: kind {:?}, want NotFound", err.kind()),
    )
}

/// `read_dir`: the directory's records, each entry's name, type and
/// length off its own.
fn dir_read() -> R {
    let entries = listing(ROOT)?;
    let shown: Vec<String> = entries
        .iter()
        .map(|(name, is_dir, _, _)| if *is_dir { format!("{name}/") } else { name.clone() })
        .collect();
    println!("fstest: {ROOT} holds: {}", shown.join(" "));
    let expected =
        [("fstest.d", true, false, 0u64), ("fstest.txt", false, true, WHOLE.len() as u64)];
    let got: Vec<(&str, bool, bool, u64)> =
        entries.iter().map(|(n, d, f, l)| (n.as_str(), *d, *f, *l)).collect();
    want(got == expected, format!("{got:?}, want {expected:?}"))
}

/// A directory larger than one read: 200 files, named by their own
/// lengths, each listed once with that length, then removed.
fn dir_many() -> R {
    const N: usize = 200;
    for i in 0..N {
        let body: Vec<u8> = (0..i).map(|j| b'a' + (j % 26) as u8).collect();
        go(fs::write(format!("{DIR}/f{i:03}"), body))?;
    }
    let mut seen = [false; N];
    for entry in go(fs::read_dir(DIR))? {
        let entry = go(entry)?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let i: usize = name[1..].parse().map_err(|_| format!("`{name}` is no fNNN"))?;
        let meta = go(entry.metadata())?;
        want(
            meta.is_file() && meta.len() == i as u64,
            format!(
                "{name}: is_file {} len {}, want a file of {i} bytes",
                meta.is_file(),
                meta.len()
            ),
        )?;
        want(
            entry.path() == Path::new(DIR).join(&*name),
            format!("path {}", entry.path().display()),
        )?;
        seen[i] = true;
    }
    want(seen.iter().all(|&s| s), "the listing lost a file")?;
    println!("fstest: {DIR} listed {N} files across its directory reads");
    for i in 0..N {
        go(fs::remove_file(format!("{DIR}/f{i:03}")))?;
    }
    Ok(())
}

/// Past one of the kernel's largest 9P messages (4072 bytes) each way:
/// 100 KiB written, and the same bytes read back.
fn large_file() -> R {
    let body = body();
    go(fs::write(BIG, &body))?;
    let back = go(fs::read(BIG))?;
    want(back == body, format!("{} of {} bytes came back", back.len(), body.len()))
}

/// `fs::copy` through the 9P tree.
fn copy() -> R {
    let copied = go(fs::copy(BIG, COPY))?;
    let back = go(fs::read(COPY))?;
    want(
        copied == 100 * 1024 && back == body(),
        format!("{copied} bytes reported, {} read back", back.len()),
    )?;
    go(fs::remove_file(BIG))?;
    go(fs::remove_file(COPY))
}

/// `rename` is a nulldir `wstat(2)` with a new name, forwarded to ramfs:
/// the file moves within its directory, and a name already taken is refused.
fn rename() -> R {
    go(fs::rename(FILE, RENAMED))?;
    want(fs::metadata(FILE).is_err(), "the old name still walks after rename")?;
    let text = go(fs::read_to_string(RENAMED))?;
    want(text == WHOLE, "the renamed file lost its contents")?;
    go(fs::write(FILE, b"taken"))?;
    let err = match fs::rename(RENAMED, FILE) {
        Err(err) => err,
        Ok(()) => return Err("rename onto an existing name was accepted".into()),
    };
    println!("fstest: rename onto {FILE}: {err}");
    go(fs::remove_file(FILE))?;
    go(fs::rename(RENAMED, FILE))?;
    let text = go(fs::read_to_string(FILE))?;
    want(text == WHOLE, "renaming back lost the contents")
}

/// `canonicalize` is the name `fd2path(2)` gives the opened file.
fn canonicalize() -> R {
    let path = go(fs::canonicalize("/tmp/fstest.d/../fstest.txt"))?;
    println!("fstest: /tmp/fstest.d/../fstest.txt canonicalizes to {}", path.display());
    want(path == Path::new(FILE), format!("{} came back, want {FILE}", path.display()))?;
    let err = fs::canonicalize(MISSING).unwrap_err();
    want(
        err.kind() == io::ErrorKind::NotFound,
        format!("canonicalize {MISSING}: kind {:?}, want NotFound", err.kind()),
    )?;
    // A `..` that climbs out of a mount point is the file server's: ramfs's
    // root is its own parent, and the lexical name would be another
    // directory.  The kernel's own name is kept — it walks again to this one.
    let stays = go(fs::canonicalize("/tmp/.."))?;
    println!("fstest: /tmp/.. canonicalizes to {}", stays.display());
    want(
        stays == Path::new("/tmp/.."),
        format!("{} came back, want the kernel's own /tmp/..", stays.display()),
    )
}

/// The kernel keeps no device name in a name it walked from one: `#c/pid`
/// is `/pid` to `fd2path(2)`, a name that does not walk again.
fn device_rooted_name() -> R {
    let path = go(fs::canonicalize("#c/pid"))?;
    println!("fstest: #c/pid canonicalizes to {}", path.display());
    want(path == Path::new("/pid"), format!("{} came back, want the kernel's /pid", path.display()))
}

fn exists() -> R {
    want(Path::new(FILE).exists(), format!("{FILE} does not exist"))?;
    want(!Path::new(MISSING).exists(), format!("{MISSING} exists"))
}

/// `remove(2)` takes a file and an empty directory alike.
fn remove() -> R {
    go(fs::remove_file(FILE))?;
    go(fs::remove_dir(DIR))?;
    want(!Path::new(FILE).exists() && !Path::new(DIR).exists(), "something survived its removal")?;
    let entries = listing(ROOT)?;
    want(entries.is_empty(), format!("{ROOT} still holds {entries:?}"))
}

/// A kernel device read: `#c/pid` names the process.
fn dev_read() -> R {
    let text = go(fs::read_to_string("/dev/pid"))?;
    let pid: u32 = text.trim().parse().map_err(|_| format!("`{text}` is not a pid"))?;
    want(
        pid == std::process::id(),
        format!("/dev/pid says {pid}, the process is {}", std::process::id()),
    )
}

/// A kernel device listed and stat'd: `/dev`, bound from `#c`.
fn dev_dir() -> R {
    let entries = listing("/dev")?;
    let names: Vec<&str> = entries.iter().map(|(name, ..)| name.as_str()).collect();
    println!("fstest: /dev holds: {}", names.join(" "));
    want(go(fs::metadata("/dev"))?.is_dir(), "/dev is not a directory")?;
    for wanted in ["cons", "pid", "time", "urandom"] {
        want(names.contains(&wanted), format!("/dev lacks {wanted}"))?;
    }
    want(
        entries.iter().all(|(_, is_dir, is_file, _)| !*is_dir && *is_file),
        format!("{entries:?}"),
    )?;
    let path = go(fs::canonicalize("/dev/pid"))?;
    println!("fstest: /dev/pid canonicalizes to {}", path.display());
    // The kernel keeps the name as it was walked — through the bind, not the device's own #c.
    want(path == Path::new("/dev/pid"), format!("{} came back, want /dev/pid", path.display()))
}

/// A kernel device with create: `/env`, bound from `#e`.
fn env_device() -> R {
    go(fs::write("/env/fstest", "a value\n"))?;
    let text = go(fs::read_to_string("/env/fstest"))?;
    want(text == "a value\n", format!("`{text}` came back, want `a value\\n`"))?;
    let meta = go(fs::metadata("/env/fstest"))?;
    let since =
        go(meta.modified())?.duration_since(SystemTime::UNIX_EPOCH).unwrap_or(Duration::ZERO);
    println!(
        "fstest: /env/fstest is a file of {} bytes, modified {} s after the epoch",
        meta.len(),
        since.as_secs()
    );
    want(
        meta.is_file() && meta.len() == 8,
        format!("is_file {} len {}", meta.is_file(), meta.len()),
    )?;
    // The kernel's devices say zero of their times; a file server's are its own.
    want(since.is_zero(), format!("a kernel device's record says {since:?} of its mtime"))?;
    go(fs::remove_file("/env/fstest"))?;
    want(!Path::new("/env/fstest").exists(), "the variable survived its removal")
}

/// `IsTerminal`: the console by its name (`fd2path(2)`); nothing else.
fn terminal() -> R {
    let streams = io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && io::stderr().is_terminal()
        && io::stdin().lock().is_terminal()
        && io::stdout().lock().is_terminal()
        && io::stderr().lock().is_terminal();
    println!("fstest: the standard streams are {}the console", if streams { "" } else { "not " });
    want(streams, "a standard stream is not the console")?;
    want(go(File::open("/dev/cons"))?.is_terminal(), "/dev/cons is not a terminal")?;
    want(!go(File::open("/dev/pid"))?.is_terminal(), "/dev/pid is a terminal")?;
    let file = go(File::create("/tmp/fstest.tty"))?;
    let is = file.is_terminal();
    drop(file);
    go(fs::remove_file("/tmp/fstest.tty"))?;
    want(!is, "a file in /tmp is a terminal")
}

/// Vectored writes and reads through `IoSlice`s.  A vectored call may
/// write or read one buffer and return, as the trait allows: r9's kernel
/// takes one buffer a call, so the loops here are any caller's.
fn vectored() -> R {
    let mut file = go(File::create(VEC))?;
    let mut out = [IoSlice::new(b"abc"), IoSlice::new(b"def")];
    let mut written = 0;
    while out.iter().any(|b| !b.is_empty()) {
        let n = go(file.write_vectored(&out))?;
        want(n > 0, "a vectored write wrote nothing")?;
        written += n;
        let mut n = n;
        for slice in out.iter_mut() {
            let take = n.min(slice.len());
            slice.advance(take);
            n -= take;
        }
    }
    drop(file);

    let (mut a, mut b) = ([0u8; 4], [0u8; 4]);
    let mut file = go(File::open(VEC))?;
    let mut bufs = [IoSliceMut::new(&mut a), IoSliceMut::new(&mut b)];
    let mut read = 0;
    loop {
        let n = go(file.read_vectored(&mut bufs))?;
        if n == 0 {
            break;
        }
        read += n;
        let mut n = n;
        for buf in bufs.iter_mut() {
            let take = n.min(buf.len());
            buf.advance(take);
            n -= take;
        }
        if bufs.iter().all(|b| b.is_empty()) {
            break;
        }
    }
    drop(file);
    go(fs::remove_file(VEC))?;
    want(
        written == 6 && read == 6 && &a == b"abcd" && &b[..2] == b"ef",
        format!("wrote {written}, read {read}: {a:02x?} {b:02x?}"),
    )
}

/// The working directory: read (`fd2path(2)` of `.`), changed by
/// `chdir(2)`, and a relative name resolved against the new one.
fn cwd() -> R {
    let start = go(std::env::current_dir())?;
    println!("fstest: the working directory is {}", start.display());
    go(std::env::set_current_dir(ROOT))?;
    let now = go(std::env::current_dir())?;
    want(now == Path::new(ROOT), format!("{} came back, want {ROOT}", now.display()))?;
    go(std::env::set_current_dir("/tmp/.."))?;
    let at = go(std::env::current_dir())?;
    println!("fstest: after chdir /tmp/.. the working directory is {}", at.display());
    want(
        at == Path::new("/tmp/.."),
        format!("{} came back, want the kernel's own /tmp/..", at.display()),
    )?;
    go(std::env::set_current_dir(ROOT))?;
    go(fs::write("fstest.cwd", b"relative\n"))?;
    let text = go(fs::read_to_string("/tmp/fstest.cwd"))?;
    go(fs::remove_file("/tmp/fstest.cwd"))?;
    want(text == "relative\n", format!("`{text}` came back from /tmp/fstest.cwd"))
}

fn temp_dir() -> R {
    let dir = std::env::temp_dir();
    want(dir == Path::new(ROOT), format!("{} came back, want {ROOT}", dir.display()))
}

/// A checksummed durability fixture: magic, sequence, kind, payload, FNV-1a.
fn durability_checksum(bytes: &[u8]) -> u32 {
    let mut hash = 0x811c_9dc5u32;
    for &b in bytes {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

const DURABILITY_MAGIC: &[u8] = b"R9DURv1";

fn durability_record(seq: u32, kind: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(DURABILITY_MAGIC);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(kind.len() as u32).to_le_bytes());
    out.extend_from_slice(kind.as_bytes());
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    let sum = durability_checksum(&out);
    out.extend_from_slice(&sum.to_le_bytes());
    out
}

fn durability_verify(got: &[u8], expected: &[u8], what: &str) -> R {
    want(got == expected, format!("{what}: readback differs from the written fixture"))?;
    want(got.len() >= 4, format!("{what}: record too short"))?;
    let body = &got[..got.len() - 4];
    let tail = &got[got.len() - 4..];
    let stored = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
    want(durability_checksum(body) == stored, format!("{what}: checksum mismatch"))
}

fn durability_verify_file(path: &Path, expected: &[u8], what: &str) -> R {
    let got = fs::read(path).map_err(|err| format!("{what}: {err}"))?;
    durability_verify(&got, expected, what)
}

fn durability_verify_records_file(path: &Path, expected: &[&[u8]], what: &str) -> R {
    let got = fs::read(path).map_err(|err| format!("{what}: {err}"))?;
    let mut want_bytes = Vec::new();
    for record in expected {
        want_bytes.extend_from_slice(record);
    }
    want(got == want_bytes, format!("{what}: readback differs from the written fixture"))?;
    let parsed = durability_parse(&got).map_err(|err| format!("{what}: {err}"))?;
    want(
        parsed.len() == expected.len(),
        format!("{what}: {} records, want {}", parsed.len(), expected.len()),
    )
}

/// The opt-in durability probe: raw block WAL/record sync and Fossil-backed
/// atomic replacement plus WAL record barriers.  Markers appear only after
/// the preceding operation or barrier succeeded.
struct DurabilityProbe {
    checks: usize,
}

impl DurabilityProbe {
    fn mark(&mut self, phase: &str) {
        self.checks += 1;
        println!("fstest: durability-barrier {phase}");
    }

    fn cutpoint(&self, cut: &str) {
        println!("fstest: durability-cutpoint {cut}");
        let _ = io::stdout().flush();
        // Park so the host can SIGKILL QEMU at this injection point before
        // the guest advances to the next operation.
        std::thread::sleep(Duration::from_millis(500));
    }

    fn finish(&self) {
        println!("fstest: durability PASS {}", self.checks);
    }
}

const RAW_INTENT_PAYLOAD: &[u8] = b"fstest raw durability intent";
const RAW_REPLY_PAYLOAD: &[u8] = b"fstest raw durability reply";
const ATOMIC_PAYLOAD: &[u8] = b"fstest atomic replacement payload";
const WAL_INTENT_PAYLOAD: &[u8] = b"fstest wal intent";
const WAL_EFFECT_PAYLOAD: &[u8] = b"fstest wal effect";
const WAL_REPLY_PAYLOAD: &[u8] = b"fstest wal reply";

fn raw_intent_record() -> Vec<u8> {
    durability_record(1, "raw-intent", RAW_INTENT_PAYLOAD)
}

fn raw_reply_record() -> Vec<u8> {
    durability_record(2, "raw-reply", RAW_REPLY_PAYLOAD)
}

fn atomic_record() -> Vec<u8> {
    durability_record(1, "atomic-temp", ATOMIC_PAYLOAD)
}

fn wal_records() -> [Vec<u8>; 3] {
    [
        durability_record(1, "wal-intent", WAL_INTENT_PAYLOAD),
        durability_record(2, "wal-effect", WAL_EFFECT_PAYLOAD),
        durability_record(3, "wal-reply", WAL_REPLY_PAYLOAD),
    ]
}

fn read_u32_le(bytes: &[u8], at: &mut usize) -> Result<u32, String> {
    if bytes.len() - *at < 4 {
        return Err(format!("truncated u32 at byte {}", *at));
    }
    let v = u32::from_le_bytes([bytes[*at], bytes[*at + 1], bytes[*at + 2], bytes[*at + 3]]);
    *at += 4;
    Ok(v)
}

/// Parse one or more checksummed records; trailing or torn bytes fail closed.
fn durability_parse(bytes: &[u8]) -> Result<Vec<(u32, String, Vec<u8>)>, String> {
    let mut at = 0usize;
    let mut records = Vec::new();
    while at < bytes.len() {
        let start = at;
        if bytes.len() - at < DURABILITY_MAGIC.len() {
            return Err(format!("truncated record header at byte {at}"));
        }
        if &bytes[at..at + DURABILITY_MAGIC.len()] != DURABILITY_MAGIC {
            return Err(format!("bad record magic at byte {at}"));
        }
        at += DURABILITY_MAGIC.len();
        let seq = read_u32_le(bytes, &mut at)?;
        let kind_len = read_u32_le(bytes, &mut at)? as usize;
        if kind_len > bytes.len() - at {
            return Err(format!("truncated record kind at byte {at}"));
        }
        let kind = String::from_utf8(bytes[at..at + kind_len].to_vec())
            .map_err(|_| "record kind is not UTF-8".to_string())?;
        at += kind_len;
        let payload_len = read_u32_le(bytes, &mut at)? as usize;
        if payload_len > bytes.len() - at {
            return Err(format!("truncated record payload at byte {at}"));
        }
        let payload = bytes[at..at + payload_len].to_vec();
        at += payload_len;
        let stored = read_u32_le(bytes, &mut at)?;
        let computed = durability_checksum(&bytes[start..at - 4]);
        if computed != stored {
            return Err(format!(
                "record checksum mismatch at byte {}: stored {stored:#x}, computed {computed:#x}",
                at - 4
            ));
        }
        records.push((seq, kind, payload));
    }
    Ok(records)
}

fn durability_expect_unsupported(label: &str, r: io::Result<()>) -> R {
    let err = match r {
        Err(err) => err,
        Ok(()) => return Err(format!("{label} succeeded, want Unsupported")),
    };
    let kind = err.kind();
    println!("fstest: durability {label}: {kind:?}");
    want(
        kind == io::ErrorKind::Unsupported,
        format!("{label} kind {kind:?}, want Unsupported (error: {err})"),
    )
}

fn durability_probe(raw: &str, fossil: &str) -> R {
    let mut probe = DurabilityProbe { checks: 0 };

    // (a) ramfs /tmp is volatile: both barrier methods must refuse.
    let ramfs_path = "/tmp/fstest.durability.ramfs";
    {
        let mut file = go(File::create(ramfs_path))?;
        go(file.write_all(b"fstest ramfs volatile fixture\n"))?;
        durability_expect_unsupported("ramfs sync_all", file.sync_all())?;
        durability_expect_unsupported("ramfs sync_data", file.sync_data())?;
    }
    let _ = fs::remove_file(ramfs_path);
    probe.mark("ramfs-unsupported");

    // (b) raw block path: two checksummed records, sync_all then sync_data.
    let raw_record_1 = raw_intent_record();
    let raw_record_2 = raw_reply_record();
    let mut raw_all = raw_record_1.clone();
    raw_all.extend_from_slice(&raw_record_2);
    let mut raw_file = go(OpenOptions::new().read(true).write(true).open(raw))?;
    go(raw_file.write_all(&raw_record_1))?;
    go(raw_file.sync_all())?;
    let mut got = vec![0u8; raw_record_1.len()];
    go(raw_file.seek(SeekFrom::Start(0)))?;
    go(raw_file.read_exact(&mut got))?;
    durability_verify(&got, &raw_record_1, "raw sync_all readback")?;
    probe.mark("raw-sync-all");
    go(raw_file.seek(SeekFrom::Start(raw_record_1.len() as u64)))?;
    go(raw_file.write_all(&raw_record_2))?;
    go(raw_file.sync_data())?;
    let mut got_all = vec![0u8; raw_all.len()];
    go(raw_file.seek(SeekFrom::Start(0)))?;
    go(raw_file.read_exact(&mut got_all))?;
    want(got_all == raw_all, "raw sync_data readback differs from both written records")?;
    durability_verify(&got_all[..raw_record_1.len()], &raw_record_1, "raw intent record readback")?;
    durability_verify(&got_all[raw_record_1.len()..], &raw_record_2, "raw reply record readback")?;
    probe.mark("raw-sync-data");
    drop(raw_file);

    // (c) Fossil-backed mount: atomic temp -> temp barrier -> rename -> parent barrier.
    let mount = Path::new(fossil);
    let temp = mount.join("fstest.durability.atomic.tmp");
    let final_path = mount.join("fstest.durability.atomic");
    let atomic_bytes = atomic_record();
    {
        let mut file = go(File::create(&temp))?;
        go(file.write_all(&atomic_bytes))?;
        probe.cutpoint("before-temp-data-flush");
        go(file.sync_all())?;
    }
    durability_verify_file(&temp, &atomic_bytes, "atomic temp readback")?;
    probe.mark("temp-data");
    probe.cutpoint("after-temp-flush-before-rename");
    go(fs::rename(&temp, &final_path))?;
    probe.cutpoint("after-rename-before-parent-sync");
    {
        let parent = go(File::open(mount))?;
        go(parent.sync_all())?;
    }
    durability_verify_file(&final_path, &atomic_bytes, "atomic final readback")?;
    probe.mark("rename-parent");
    probe.cutpoint("after-parent-sync");
    probe.cutpoint("before-intent");

    // (d) Fossil-backed WAL: intent barrier -> effect -> reply barrier.
    let wal_path = mount.join("fstest.durability.wal");
    let [intent, effect, reply] = wal_records();
    let mut wal_file = go(File::create(&wal_path))?;
    go(wal_file.write_all(&intent))?;
    go(wal_file.sync_all())?;
    durability_verify_records_file(&wal_path, &[&intent], "wal intent readback")?;
    probe.mark("intent");
    probe.cutpoint("after-intent-before-effect");
    go(wal_file.write_all(&effect))?;
    go(wal_file.sync_all())?;
    durability_verify_records_file(&wal_path, &[&intent, &effect], "wal effect readback")?;
    probe.mark("effect");
    probe.cutpoint("after-effect-before-reply");
    go(wal_file.write_all(&reply))?;
    go(wal_file.sync_data())?;
    durability_verify_records_file(&wal_path, &[&intent, &effect, &reply], "wal reply readback")?;
    probe.mark("reply");
    probe.cutpoint("after-reply-before-response");
    drop(wal_file);

    probe.finish();
    Ok(())
}

/// Independent recovery reader: validate the durable raw records and the
/// crashed Fossil namespace/WAL fixture.  Complete old or new atomic state
/// is valid; WAL must be a valid committed/recoverable prefix with no torn,
/// duplicate, corrupt, or trailing record.
fn durability_verify_fixtures(raw: &str, fossil: &str) -> R {
    let mut checks = 0usize;

    let raw_record_1 = raw_intent_record();
    let raw_record_2 = raw_reply_record();
    let mut raw_file = go(File::open(raw))?;
    let mut got = vec![0u8; raw_record_1.len()];
    go(raw_file.read_exact(&mut got))?;
    durability_verify(&got, &raw_record_1, "recover raw intent record")?;
    let mut got_reply = vec![0u8; raw_record_2.len()];
    go(raw_file.read_exact(&mut got_reply))?;
    durability_verify(&got_reply, &raw_record_2, "recover raw reply record")?;
    checks += 2;

    let mount = Path::new(fossil);
    let final_path = mount.join("fstest.durability.atomic");
    match fs::read(&final_path) {
        Ok(got) => durability_verify(&got, &atomic_record(), "recover atomic final")?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(format!("recover atomic final: {err}")),
    }
    checks += 1;

    let wal_path = mount.join("fstest.durability.wal");
    let wal_bytes = match fs::read(&wal_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(format!("recover wal: {err}")),
    };
    let parsed = durability_parse(&wal_bytes)?;
    want(parsed.len() <= 3, format!("recover wal: {} records, want at most 3", parsed.len()))?;
    let expected = [
        (1u32, "wal-intent", WAL_INTENT_PAYLOAD),
        (2u32, "wal-effect", WAL_EFFECT_PAYLOAD),
        (3u32, "wal-reply", WAL_REPLY_PAYLOAD),
    ];
    for (i, (seq, kind, payload)) in parsed.iter().enumerate() {
        let (want_seq, want_kind, want_payload) = expected[i];
        want(
            *seq == want_seq && kind.as_str() == want_kind && payload.as_slice() == want_payload,
            format!("recover wal: record {i} differs from expected {want_kind}"),
        )?;
    }
    checks += 1;
    println!("fstest: durability-recover PASS {checks}");
    Ok(())
}

fn durability_fail(what: &str) -> ! {
    println!("fstest: durability FAIL {what}");
    println!("fstest: FAIL durability: {what}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = args.first() {
        if first == "--durability-probe" && args.len() == 3 {
            if let Err(what) = durability_probe(&args[1], &args[2]) {
                durability_fail(&what);
            }
            return;
        }
        if first == "--durability-verify" && args.len() == 3 {
            if let Err(what) = durability_verify_fixtures(&args[1], &args[2]) {
                durability_fail(&what);
            }
            return;
        }
        durability_fail(
            "usage: fstest [--durability-probe|--durability-verify] <raw-block-path> <fossil-mount-path>",
        );
    }
    let checks: [(&str, fn() -> R); 32] = [
        ("open-missing", open_missing),
        ("nul-in-name", nul_in_name),
        ("open-no-access", open_no_access),
        ("create-write", create_write),
        ("read-back", read_back),
        ("create-keeps", create_keeps),
        ("create-truncates", create_truncates),
        ("append", append),
        ("seek", seek),
        ("metadata", metadata),
        ("create-new", create_new),
        ("no-links", no_links),
        ("create-dir", create_dir),
        ("create-over-dir", create_over_dir),
        ("dir-read", dir_read),
        ("dir-many", dir_many),
        ("remove-not-empty", remove_not_empty),
        ("readdir-of-file", readdir_of_file),
        ("large-file", large_file),
        ("copy", copy),
        ("rename", rename),
        ("canonicalize", canonicalize),
        ("device-rooted-name", device_rooted_name),
        ("exists", exists),
        ("remove", remove),
        ("dev-read", dev_read),
        ("dev-dir", dev_dir),
        ("env-device", env_device),
        ("terminal", terminal),
        ("vectored", vectored),
        ("cwd", cwd),
        ("temp-dir", temp_dir),
    ];
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("fstest: ok {name}"),
            Err(what) => {
                println!("fstest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
    }
    println!("fstest: PASS {} checks", checks.len());
}
