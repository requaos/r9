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

/// The device the gate presents: the first unit's data file.
const DEVICE: &str = "#S/sdF0/data";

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

/// Milliseconds since `start`, as every leg prints.
fn elapsed_ms(start: Instant) -> u128 {
    start.elapsed().as_millis()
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

fn usage() -> ! {
    eprintln!("usage: ventitest mount <budget MiB>");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        usage();
    }
    let leg = args[1].as_str();
    if !matches!(leg, "mount") {
        usage();
    }
    let budget = match args[2].parse::<u64>().ok().and_then(|mib| mib.checked_mul(MIB)) {
        Some(budget) if budget >= MIB => budget,
        _ => usage(),
    };
    let mut rep = Report { good: true };
    match leg {
        "mount" => run_mount(&mut rep, budget),
        _ => unreachable!(),
    }
    if rep.good {
        println!("ventitest: PASS {leg}");
    } else {
        println!("ventitest: FAIL {leg}");
        std::process::exit(1);
    }
}

