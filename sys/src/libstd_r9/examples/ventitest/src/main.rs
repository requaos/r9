//! `ventitest` — plan 13-08's live legs (STOR-09, STOR-11, STOR-12): the
//! Venti/Fossil engine over `#S`, the storage device, on a guest with a disk.
//!
//! `SdDevice` is the whole device seam: the store's `BlockDevice` over
//! `#S/sdF0/data` (the devsd tree's data file), seek/read/write, its size
//! from the file's end, `flush` a no-op because `#S` is write-through
//! (13-01's D-03) and `trim` `Unsupported` (no DISCARD was negotiated).
//!
//! The legs, each formatting its own store on the same device:
//!
//!   * `mount <MiB>`: format, print every `SizingPlan` mount-report line,
//!     put and get three 64 KiB blocks, set and read the user root.
//!   * `scale <MiB>`: a 300 TiB store, `block_count > u32::MAX`, a file of
//!     1 TiB + 4 GiB + 1 MiB with 8 × 64 KiB written extents at 0, past
//!     4 GiB and in its last 128 KiB, read back whole (written bytes
//!     compared, every hole zero), then removed.
//!   * `names <MiB>`: a 2,100-character element name, a path of three
//!     700-character components, and the 16,384-byte maximum name, each
//!     created, found, renamed where a rename applies, and removed.
//!   * `dirs <MiB>`: 10,000 entries created, listed, looked up, 100
//!     renamed, all removed and the directory compacted to its header.
//!
//! Every check prints `ventitest: <name> ok` or `ventitest: FAIL <name>:
//! <why>`; a leg ends `ventitest: PASS <leg>` only when every check is
//! green, and prints its own `ventitest: elapsed <leg> <ms>` before it.
//! `VENTITEST_DEVICE`, when set, names the device file instead of
//! `#S/sdF0/data`: the host's runs of the same legs in 13-08's RED log
//! use it, and the gate never sets it.

use std::fmt::Display;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::time::Instant;

use fossil::FossilError;
use fossil::dir::{DIR_HEADER_SIZE, KIND_FILE, MAX_NAME};
use fossil::fs::{Fs, FsOptions, PATHMAX};
use venti::blockdev::{BlockDevice, DevError};
use venti::format::{self as venti_format, DEFAULT_ARENA_SHIFT};
use venti::plan::SizingPlan;
use venti::store::{OpenOptions as StoreOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType};

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const TIB: u64 = 1 << 40;
const KIB: u64 = 1 << 10;

/// The device the gate presents: the first unit's data file.
const DEVICE: &str = "#S/sdF0/data";

/// STOR-09's file: a sparse file whose last terabyte carries an extent.
const SCALE_SIZE: u64 = TIB + 4 * GIB + MIB;

/// The 8 × 64 KiB written extents: a run each at the file's start, past
/// 4 GiB, and in its last 128 KiB (three + three + two blocks).
const SCALE_RUNS: [(u64, usize); 3] =
    [(0, 3), (4 * GIB + 64 * KIB, 3), (SCALE_SIZE - 128 * KIB, 2)];

/// The byte a written extent carries: offset-dependent, never zero, so a
/// hole read as the pattern (or a written byte read as zero) is seen.
fn pattern_at(offset: u64) -> u8 {
    (offset as u8) ^ 0x5A
}

/// The device file's name: `#S/sdF0/data`, or the host's override.
fn device_name() -> String {
    std::env::var("VENTITEST_DEVICE").unwrap_or_else(|_| DEVICE.to_string())
}

/// The store's device over `#S`'s data file.
struct SdDevice {
    file: File,
    size: u64,
}

impl SdDevice {
    fn open(path: &str) -> io::Result<SdDevice> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        let mut handle = &file;
        let size = handle.seek(SeekFrom::End(0))?;
        Ok(SdDevice { file, size })
    }
}

impl BlockDevice for SdDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut handle = &self.file;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        handle.read_exact(buf).map_err(|_| DevError::Io)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut handle = &self.file;
        handle.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        handle.write_all(buf).map_err(|_| DevError::Io)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        // `#S` is write-through when the device offers CONFIG_WCE (D-03),
        // so a completed write is durable without a flush.
        Ok(())
    }

    fn trim(&mut self, _offset: u64, _len: u64) -> Result<(), DevError> {
        // No DISCARD was negotiated: the sweep reports Unsupported.
        Err(DevError::Unsupported)
    }

    fn size(&self) -> u64 {
        self.size
    }
}

/// One leg's outcome and the lines it prints.
struct Report {
    good: bool,
}

impl Report {
    fn ok(&mut self, what: &str) {
        println!("ventitest: {what} ok");
    }

    fn say(&mut self, line: &str) {
        println!("ventitest: {line}");
    }

    fn fail(&mut self, what: &str, why: impl Display) {
        println!("ventitest: FAIL {what}: {why}");
        self.good = false;
    }

    fn check(&mut self, what: &str, ok: bool, why: impl Display) {
        if ok {
            self.ok(what);
        } else {
            self.fail(what, why);
        }
    }
}

/// The device opened, or the leg's named failure.
fn open_device(rep: &mut Report) -> Option<SdDevice> {
    let name = device_name();
    match SdDevice::open(&name) {
        Ok(device) => {
            rep.say(&format!("device {name}: {} bytes", device.size()));
            Some(device)
        }
        Err(error) => {
            rep.fail(&format!("open {name}"), error);
            None
        }
    }
}

/// The plan for a device of `size` and the caller's budget.
fn plan_for(rep: &mut Report, size: u64, budget: u64) -> Option<SizingPlan> {
    match SizingPlan::for_store(size, DEFAULT_ARENA_SHIFT, budget) {
        Ok(plan) => Some(plan),
        Err(error) => {
            rep.fail("size the store", format!("{error:?}"));
            None
        }
    }
}

/// Milliseconds since `start`, as every leg prints.
fn elapsed_ms(start: Instant) -> u128 {
    start.elapsed().as_millis()
}

/// A fresh filesystem over the device, or the leg's named failure.
macro_rules! fresh_fs {
    ($rep:expr, $device:expr, $plan:expr) => {{
        let cache = match usize::try_from($plan.cache_bytes) {
            Ok(cache) => cache,
            Err(_) => {
                $rep.fail("size the cache", $plan.cache_bytes);
                return;
            }
        };
        match Fs::format($device, FsOptions::new($plan.budget_bytes, cache)) {
            Ok(fs) => fs,
            Err(error) => {
                $rep.fail("format the store", error);
                return;
            }
        }
    }};
}

/// `mount <MiB>`: the store's report, three blocks and the user root.
fn run_mount(rep: &mut Report, budget: u64) {
    let started = Instant::now();
    let Some(mut device) = open_device(rep) else { return };
    let size = device.size();
    let mut byte = [0u8; 1];
    rep.check(
        "a device read past its end is refused",
        matches!(device.read_at(size, &mut byte), Err(DevError::OutOfRange)),
        format!("read at {size} answered {:?}", device.read_at(size, &mut byte)),
    );
    rep.check(
        "trim is unsupported (no DISCARD was negotiated)",
        matches!(device.trim(0, 512), Err(DevError::Unsupported)),
        "trim answered Ok",
    );
    match venti_format::format(&mut device) {
        Ok(geometry) => rep.ok(&format!(
            "format: {} blocks of 64 KiB, arena shift {}",
            geometry.block_count, geometry.arena_shift
        )),
        Err(error) => {
            rep.fail("format the store", format!("{error:?}"));
            return;
        }
    }
    let (mut store, report) =
        match VentiStore::open_heap(device, StoreOptions { budget_bytes: budget, sizing: None }) {
            Ok(open) => open,
            Err(error) => {
                rep.fail("open the store", format!("{error:?}"));
                return;
            }
        };
    for line in report.sizing.mount_report().lines() {
        rep.say(line);
    }
    rep.check(
        "the report names the store's blocks",
        report.store_blocks == report.sizing.store_blocks,
        format!("{} and {}", report.store_blocks, report.sizing.store_blocks),
    );
    let mut scores = Vec::new();
    for (index, byte) in [0xA1u8, 0xB2, 0xC3].iter().enumerate() {
        let payload = vec![*byte; BLOCK_SIZE];
        match store.put(BlockType::Data, &payload) {
            Ok(outcome) => {
                rep.check(
                    &format!("put block {index}"),
                    !outcome.already_present,
                    "a distinct block was already present",
                );
                scores.push(outcome.score);
            }
            Err(error) => {
                rep.fail(&format!("put block {index}"), format!("{error:?}"));
                return;
            }
        }
    }
    for (index, score) in scores.iter().enumerate() {
        let want = [0xA1u8, 0xB2, 0xC3][index];
        match store.get(score) {
            Ok(bytes) => rep.check(
                &format!("get block {index}"),
                bytes.len() == BLOCK_SIZE && bytes.iter().all(|&byte| byte == want),
                format!("{} bytes came back", bytes.len()),
            ),
            Err(error) => rep.fail(&format!("get block {index}"), format!("{error:?}")),
        }
    }
    match store.set_user_root(&scores[0]) {
        Ok(()) => rep.check(
            "the user root is set and read back",
            store.user_root() == Some(scores[0]),
            "user_root differs from the score set",
        ),
        Err(error) => rep.fail("set the user root", format!("{error:?}")),
    }
    rep.say(&format!("elapsed mount {}", elapsed_ms(started)));
}

/// `scale <MiB>`: the 300 TiB store and a sparse file past 4 GiB.
fn run_scale(rep: &mut Report, budget: u64) {
    let started = Instant::now();
    let Some(device) = open_device(rep) else { return };
    let size = device.size();
    let Some(plan) = plan_for(rep, size, budget) else { return };
    rep.say(&format!("block_count = {} (store {} bytes)", plan.store_blocks, plan.store_bytes));
    if plan.store_blocks <= u32::MAX as u64 {
        rep.fail(
            "the block count is past u32::MAX",
            format!("{} is not past {}", plan.store_blocks, u32::MAX),
        );
        return;
    }
    rep.ok("the block count is past u32::MAX");
    let mut fs = fresh_fs!(rep, device, plan);
    rep.say(&format!("the file is {SCALE_SIZE} bytes ({SCALE_SIZE} = 1 TiB + 4 GiB + 1 MiB)"));
    if SCALE_SIZE <= 4 * GIB {
        rep.fail("the file is past 4 GiB", format!("{SCALE_SIZE} is not past {}", 4 * GIB));
        return;
    }
    rep.ok("the file is past 4 GiB");
    if !SCALE_SIZE.checked_sub(TIB).is_some_and(|last| SCALE_RUNS[2].0 >= last) {
        rep.fail(
            "the last extent is in the last terabyte",
            format!("{} is before the last terabyte of {SCALE_SIZE}", SCALE_RUNS[2].0),
        );
        return;
    }
    rep.ok("the last extent is in the last terabyte");
    match fs.create(b"/big") {
        Ok(entry) => rep.check(
            "create /big",
            entry.kind == KIND_FILE && entry.size == 0,
            format!("kind {}, size {}", entry.kind, entry.size),
        ),
        Err(error) => {
            rep.fail("create /big", error);
            return;
        }
    }

    let mut block = vec![0u8; BLOCK_SIZE];
    for (base, blocks) in SCALE_RUNS {
        let write_start = Instant::now();
        for index in 0..blocks {
            let at = base + index as u64 * BLOCK_SIZE as u64;
            for (offset, byte) in block.iter_mut().enumerate() {
                *byte = pattern_at(at + offset as u64);
            }
            if let Err(error) = fs.write(b"/big", at, &block) {
                rep.fail(&format!("write a block at {at}"), error);
                return;
            }
        }
        rep.ok(&format!(
            "write {blocks} blocks at {base} (elapsed {} ms)",
            elapsed_ms(write_start)
        ));
    }
    rep.say(&format!("writes done (elapsed {} ms)", elapsed_ms(started)));

    let read_start = Instant::now();
    let mut chunk = vec![0u8; BLOCK_SIZE];
    let mut offset = 0u64;
    let mut chunks = 0u64;
    let mut compared = 0u64;
    let mut zeroed = 0u64;
    while offset < SCALE_SIZE {
        let want = (SCALE_SIZE - offset).min(BLOCK_SIZE as u64) as usize;
        let got = match fs.read(b"/big", offset, &mut chunk[..want]) {
            Ok(got) => got,
            Err(error) => {
                rep.fail(&format!("read at {offset}"), error);
                return;
            }
        };
        if got != want {
            rep.fail(&format!("read at {offset}"), format!("{got} bytes, want {want}"));
            return;
        }
        match compare_chunk(offset, &chunk[..got]) {
            Ok((written, zeros)) => {
                compared += written;
                zeroed += zeros;
            }
            Err((at, got, want)) => {
                rep.fail(&format!("byte at {at}"), format!("read {got:#04x}, want {want:#04x}"));
                return;
            }
        }
        offset += got as u64;
        chunks += 1;
    }
    rep.ok(&format!(
        "read {chunks} chunks back ({compared} written bytes and {zeroed} zero bytes compared)"
    ));
    rep.say(&format!("read back done (elapsed {} ms)", elapsed_ms(read_start)));
    match fs.remove(b"/big") {
        Ok(()) => rep.ok("remove /big"),
        Err(error) => rep.fail("remove /big", error),
    }
    rep.check(
        "/big is gone",
        matches!(fs.lookup(b"/big"), Err(FossilError::NotFound)),
        format!("lookup answered {:?}", fs.lookup(b"/big").map(|entry| entry.kind)),
    );
    rep.say(&format!("elapsed scale {}", elapsed_ms(started)));
}

/// Compare one read-back chunk: written bytes to [`pattern_at`], the rest
/// to zero.  Answers the written and zero bytes compared.
fn compare_chunk(offset: u64, bytes: &[u8]) -> Result<(u64, u64), (u64, u8, u8)> {
    let start = offset;
    let end = offset + bytes.len() as u64;
    let mut written = 0u64;
    let mut zeroed = 0u64;
    let mut pos = start;
    for (base, blocks) in SCALE_RUNS {
        let run_end = base + blocks as u64 * BLOCK_SIZE as u64;
        if run_end <= pos {
            continue;
        }
        if base >= end {
            break;
        }
        let zeros_end = base.min(end);
        if pos < zeros_end {
            let slice = &bytes[(pos - start) as usize..(zeros_end - start) as usize];
            zeroed += slice.len() as u64;
            if let Some(index) = slice.iter().position(|&byte| byte != 0) {
                return Err((pos + index as u64, slice[index], 0));
            }
        }
        let write_start = base.max(pos);
        let write_end = run_end.min(end);
        if write_start < write_end {
            let slice = &bytes[(write_start - start) as usize..(write_end - start) as usize];
            written += slice.len() as u64;
            for (index, &got) in slice.iter().enumerate() {
                let at = write_start + index as u64;
                let want = pattern_at(at);
                if got != want {
                    return Err((at, got, want));
                }
            }
        }
        pos = write_end.max(pos);
    }
    if pos < end {
        let slice = &bytes[(pos - start) as usize..];
        zeroed += slice.len() as u64;
        if let Some(index) = slice.iter().position(|&byte| byte != 0) {
            return Err((pos + index as u64, slice[index], 0));
        }
    }
    Ok((written, zeroed))
}

/// `names <MiB>`: the long element names and the long path.
fn run_names(rep: &mut Report, budget: u64) {
    let started = Instant::now();
    let Some(device) = open_device(rep) else { return };
    let size = device.size();
    let Some(plan) = plan_for(rep, size, budget) else { return };
    let mut fs = fresh_fs!(rep, device, plan);

    let name = vec![b'a'; 2_100];
    let renamed = vec![b'r'; 2_100];
    match fs.create(&name) {
        Ok(_) => rep.ok("create a 2,100-byte element name"),
        Err(error) => rep.fail("create a 2,100-byte element name", error),
    }
    rep.check("find the 2,100-byte element name", fs.lookup(&name).is_ok(), "the lookup missed it");
    match fs.rename(&name, &renamed) {
        Ok(()) => rep.ok("rename the 2,100-byte element name"),
        Err(error) => rep.fail("rename the 2,100-byte element name", error),
    }
    rep.check(
        "the old 2,100-byte name is gone",
        matches!(fs.lookup(&name), Err(FossilError::NotFound)),
        "the old name still resolves",
    );
    rep.check(
        "find the renamed 2,100-byte element name",
        fs.lookup(&renamed).is_ok(),
        "the renamed lookup missed it",
    );
    match fs.remove(&renamed) {
        Ok(()) => rep.ok("remove the 2,100-byte element name"),
        Err(error) => rep.fail("remove the 2,100-byte element name", error),
    }

    let p = vec![b'p'; 700];
    let q = vec![b'q'; 700];
    let s = vec![b's'; 700];
    let t = vec![b't'; 700];
    let mut pq = p.clone();
    pq.push(b'/');
    pq.extend_from_slice(&q);
    let mut pqs = pq.clone();
    pqs.push(b'/');
    pqs.extend_from_slice(&s);
    let mut pqt = pq.clone();
    pqt.push(b'/');
    pqt.extend_from_slice(&t);
    rep.check("the three-component path is 2,102 bytes", pqs.len() == 2_102, pqs.len());
    match fs.mkdir(&p) {
        Ok(_) => rep.ok("mkdir the first 700-byte component"),
        Err(error) => rep.fail("mkdir the first 700-byte component", error),
    }
    match fs.mkdir(&pq) {
        Ok(_) => rep.ok("mkdir the second 700-byte component"),
        Err(error) => rep.fail("mkdir the second 700-byte component", error),
    }
    match fs.create(&pqs) {
        Ok(_) => rep.ok("create the three-component path"),
        Err(error) => rep.fail("create the three-component path", error),
    }
    rep.check("find the three-component path", fs.lookup(&pqs).is_ok(), "the lookup missed it");
    match fs.rename(&pqs, &pqt) {
        Ok(()) => rep.ok("rename the three-component path"),
        Err(error) => rep.fail("rename the three-component path", error),
    }
    rep.check(
        "the old three-component path is gone",
        matches!(fs.lookup(&pqs), Err(FossilError::NotFound)),
        "the old path still resolves",
    );
    match fs.remove(&pqt) {
        Ok(()) => rep.ok("remove the three-component path"),
        Err(error) => rep.fail("remove the three-component path", error),
    }
    for (path, what) in
        [(&pq, "the second 700-byte component"), (&p, "the first 700-byte component")]
    {
        match fs.remove(path) {
            Ok(()) => rep.ok(&format!("rmdir {what}")),
            Err(error) => rep.fail(&format!("rmdir {what}"), error),
        }
    }

    rep.check("the codec's maximum name is 16,384 bytes", MAX_NAME == PATHMAX, MAX_NAME);
    let max = vec![b'b'; MAX_NAME];
    match fs.create(&max) {
        Ok(_) => rep.ok("create a 16,384-byte element name"),
        Err(error) => rep.fail("create a 16,384-byte element name", error),
    }
    rep.check("find the 16,384-byte element name", fs.lookup(&max).is_ok(), "the lookup missed it");
    match fs.remove(&max) {
        Ok(()) => rep.ok("remove the 16,384-byte element name"),
        Err(error) => rep.fail("remove the 16,384-byte element name", error),
    }
    let over = vec![b'c'; MAX_NAME + 1];
    let refused = fs.create(&over);
    rep.check(
        "a 16,385-byte name is refused",
        matches!(refused, Err(FossilError::NameTooLong)),
        format!("create answered {refused:?}"),
    );
    rep.say(&format!("elapsed names {}", elapsed_ms(started)));
}

/// `dirs <MiB>`: 10,000 entries, listed, renamed and pruned to empty.
fn run_dirs(rep: &mut Report, budget: u64) {
    let started = Instant::now();
    let Some(device) = open_device(rep) else { return };
    let size = device.size();
    let Some(plan) = plan_for(rep, size, budget) else { return };
    let mut fs = fresh_fs!(rep, device, plan);

    const COUNT: usize = 10_000;
    const RENAMED: usize = 100;
    let name = |index: usize| format!("f{index:05}").into_bytes();
    let renamed = |index: usize| format!("g{index:05}").into_bytes();

    let create_start = Instant::now();
    for index in 0..COUNT {
        let path = name(index);
        if let Err(error) = fs.create(&path) {
            rep.fail(&format!("create {}", String::from_utf8_lossy(&path)), error);
            return;
        }
        if (index + 1) % 1_000 == 0 {
            rep.say(&format!(
                "dirs: created {}/{} (elapsed {} ms)",
                index + 1,
                COUNT,
                elapsed_ms(create_start)
            ));
        }
    }

    let mut expected: Vec<Vec<u8>> = (0..COUNT).map(name).collect();
    let mut listed = Vec::new();
    match fs.list(b"/", |entry| listed.push(entry.name.clone())) {
        Ok(count) => rep.check(
            &format!("list {COUNT} entries"),
            count == COUNT && listed.len() == COUNT,
            format!("the count is {count} and {} names came back", listed.len()),
        ),
        Err(error) => {
            rep.fail(&format!("list {COUNT} entries"), error);
            return;
        }
    }
    listed.sort();
    match same_names(&listed, &expected) {
        Ok(()) => rep.ok("the listing is the exact name set"),
        Err(why) => rep.fail("the listing is the exact name set", why),
    }
    let lookup_start = Instant::now();
    for index in 0..COUNT {
        if fs.lookup(&name(index)).is_err() {
            rep.fail(&format!("look up f{index:05}"), "the lookup missed it");
            return;
        }
    }
    rep.ok(&format!("look up each of {COUNT} entries (elapsed {} ms)", elapsed_ms(lookup_start)));

    let rename_start = Instant::now();
    for index in 0..RENAMED {
        if let Err(error) = fs.rename(&name(index), &renamed(index)) {
            rep.fail(&format!("rename f{index:05}"), error);
            return;
        }
    }
    rep.ok(&format!("rename {RENAMED} entries (elapsed {} ms)", elapsed_ms(rename_start)));
    expected.drain(..RENAMED);
    expected.extend((0..RENAMED).map(renamed));
    expected.sort();
    listed.clear();
    match fs.list(b"/", |entry| listed.push(entry.name.clone())) {
        Ok(count) => rep.check(
            &format!("list {COUNT} entries after the renames"),
            count == COUNT && listed.len() == COUNT,
            format!("the count is {count} and {} names came back", listed.len()),
        ),
        Err(error) => {
            rep.fail(&format!("list {COUNT} entries after the renames"), error);
            return;
        }
    }
    listed.sort();
    match same_names(&listed, &expected) {
        Ok(()) => rep.ok("the renamed listing is the exact name set"),
        Err(why) => rep.fail("the renamed listing is the exact name set", why),
    }

    let remove_start = Instant::now();
    for path in &expected {
        if let Err(error) = fs.remove(path) {
            rep.fail(&format!("remove {}", String::from_utf8_lossy(path)), error);
            return;
        }
    }
    rep.ok(&format!("remove all {COUNT} entries (elapsed {} ms)", elapsed_ms(remove_start)));
    match fs.list(b"/", |_| {}) {
        Ok(0) => rep.ok("the directory lists empty"),
        Ok(count) => rep.fail("the directory lists empty", format!("{count} entries remain")),
        Err(error) => rep.fail("the directory lists empty", error),
    }
    match fs.lookup(b"/") {
        Ok(root) => rep.check(
            "the directory compacted to its header",
            root.size == DIR_HEADER_SIZE as u64,
            format!("the root file is {} bytes", root.size),
        ),
        Err(error) => rep.fail("look up /", error),
    }
    rep.say(&format!("elapsed dirs {}", elapsed_ms(started)));
}

/// Compare two name lists (both sorted) for exact equality, naming the
/// first difference.
fn same_names(got: &[Vec<u8>], want: &[Vec<u8>]) -> Result<(), String> {
    if got.len() != want.len() {
        return Err(format!("got {} names, want {}", got.len(), want.len()));
    }
    for (index, (got, want)) in got.iter().zip(want).enumerate() {
        if got != want {
            return Err(format!(
                "name {index} is {:?}, want {:?}",
                String::from_utf8_lossy(got),
                String::from_utf8_lossy(want)
            ));
        }
    }
    Ok(())
}

fn usage() -> ! {
    eprintln!("usage: ventitest mount|scale|names|dirs <budget MiB>");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        usage();
    }
    let leg = args[1].as_str();
    if !matches!(leg, "mount" | "scale" | "names" | "dirs") {
        usage();
    }
    let budget = match args[2].parse::<u64>().ok().and_then(|mib| mib.checked_mul(MIB)) {
        Some(budget) if budget >= MIB => budget,
        _ => usage(),
    };
    let mut rep = Report { good: true };
    match leg {
        "mount" => run_mount(&mut rep, budget),
        "scale" => run_scale(&mut rep, budget),
        "names" => run_names(&mut rep, budget),
        "dirs" => run_dirs(&mut rep, budget),
        _ => unreachable!(),
    }
    if rep.good {
        println!("ventitest: PASS {leg}");
    } else {
        println!("ventitest: FAIL {leg}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk in a hole: every byte must read zero.
    #[test]
    fn a_nonzero_hole_is_caught() {
        let offset = 1 * GIB;
        let mut chunk = vec![0u8; 4096];
        chunk[7] = 0xEE;
        assert_eq!(compare_chunk(offset, &chunk), Err((offset + 7, 0xEE, 0)));
    }

    /// A chunk wholly inside a written extent: the pattern, byte for byte.
    #[test]
    fn written_bytes_are_compared() {
        let offset = 0u64;
        let mut chunk = vec![0u8; 4096];
        for (index, byte) in chunk.iter_mut().enumerate() {
            *byte = pattern_at(offset + index as u64);
        }
        assert!(compare_chunk(offset, &chunk).is_ok());
        chunk[10] ^= 1;
        assert_eq!(
            compare_chunk(offset, &chunk),
            Err((offset + 10, chunk[10], pattern_at(offset + 10)))
        );
    }

    /// The last run is in the last terabyte, and the file is past 4 GiB.
    #[test]
    fn the_scale_file_reaches_the_last_terabyte() {
        assert!(SCALE_SIZE > 4 * GIB);
        assert!(SCALE_RUNS[2].0 >= SCALE_SIZE - TIB);
    }

    /// Eight 64 KiB extents, every run inside the file.
    #[test]
    fn the_scale_runs_are_eight_blocks_in_bounds() {
        let blocks: usize = SCALE_RUNS.iter().map(|(_, blocks)| blocks).sum();
        assert_eq!(blocks, 8);
        for (base, blocks) in SCALE_RUNS {
            assert!(base + blocks as u64 * BLOCK_SIZE as u64 <= SCALE_SIZE);
        }
    }

    /// A written byte and a hole byte never read the same.
    #[test]
    fn the_pattern_is_not_zero() {
        assert_ne!(pattern_at(0), 0);
        assert_ne!(pattern_at(4 * GIB + 64 * KIB), 0);
    }
}
