//! `fpprobe` — the user FP/SIMD register survival probe.
//!
//! The register file itself is the binary crate's `arch_probe` module,
//! behind [`FpBackend`]; this module is the leg logic and the donor's
//! markers.  The legs that need a raw `Ureg` (a note handler's saved
//! registers, `NSAVE`, DAIF masking and the demand-fault boundary) are
//! not reachable through safe `std`; the probes that a safe program can
//! make — pattern load/store across syscalls, yields, blocks, spins,
//! preemption, fork-image copies and notes — run here.
#![forbid(unsafe_code)]

use std::io::Write;
use std::process::Command;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::Duration;

use crate::args::short_flags;

/// One differing field, already formatted as the donor prints it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FpDiff {
    pub field: String,
    pub want: String,
    pub got: String,
    pub nbad: usize,
}

/// The architecture's FP/SIMD register file.
pub trait FpBackend: Sync {
    /// The live state as the backend's canonical bytes.
    fn save(&self) -> Vec<u8>;
    /// Load a state saved by [`pattern`](Self::pattern) or
    /// [`default_state`](Self::default_state).
    fn restore(&self, state: &[u8]);
    /// A state unique to (seed, round).
    fn pattern(&self, seed: i32, round: i32) -> Vec<u8>;
    /// What a fresh exec's image starts with.
    fn default_state(&self) -> Vec<u8>;
    /// The first user-visible difference, if any.
    fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff>;
    /// `state` without the registers a Rust call may clobber (the ABI's caller-saved vectors).
    fn call_saved(&self, state: &[u8]) -> Vec<u8> {
        caller_saved_zeroed(state)
    }
    /// `state` loaded, `n` of `leg`'s syscalls and the save in one asm window; `None` uses std.
    fn syscall_window(&self, _state: &[u8], _leg: SysLeg, _n: usize) -> Option<Vec<u8>> {
        None
    }
}

/// The syscall a register window issues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SysLeg {
    Syscall,
    Errstr,
}

const NLEG: usize = 5;
const MAXWORKER: usize = 8;
const LEGNAME: [&str; NLEG] = ["syscall", "yield", "block", "spin", "errstr"];

static SINK: AtomicI64 = AtomicI64::new(0);

struct Opts {
    eflag: bool,
    rounds: usize,
    prounds: usize,
    spinn: i64,
    nworker: usize,
    fsel: Option<String>,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let (flags, operands) = short_flags(args, &['n', 'p', 's', 'w', 'F'])?;
    if !operands.is_empty() {
        return Err(
            "usage: fpprobe [-n rounds] [-p rounds] [-s spin] [-w workers] [-F sublegs]".into()
        );
    }
    let mut opts = Opts {
        eflag: false,
        rounds: 20,
        prounds: if cfg!(target_arch = "x86_64") { 4 } else { 8 },
        spinn: if cfg!(target_arch = "x86_64") { 20_000_000 } else { 2_000_000 },
        nworker: 2,
        fsel: None,
    };
    for (flag, value) in flags {
        let value = value.unwrap_or_default();
        match flag {
            'e' => opts.eflag = true,
            'n' => opts.rounds = value.parse().map_err(|_| "usage: fpprobe -n rounds")?,
            'p' => opts.prounds = value.parse().map_err(|_| "usage: fpprobe -p rounds")?,
            's' => opts.spinn = value.parse().map_err(|_| "usage: fpprobe -s spin")?,
            'w' => {
                opts.nworker = value.parse().map_err(|_| "usage: fpprobe -w workers")?;
                if !(1..=MAXWORKER).contains(&opts.nworker) {
                    return Err("usage: fpprobe [-n rounds] [-p rounds] [-s spin] [-w workers] [-F sublegs]".into());
                }
            }
            'F' => opts.fsel = Some(value),
            _ => {
                return Err(
                    "usage: fpprobe [-n rounds] [-p rounds] [-s spin] [-w workers] [-F sublegs]"
                        .into(),
                );
            }
        }
    }
    Ok(opts)
}

pub fn run(
    args: &[String],
    out: &mut dyn Write,
    fp: &dyn FpBackend,
    entry: &[u8],
) -> Result<(), String> {
    let opts = parse(args)?;
    if opts.eflag {
        let default = fp.default_state();
        if let Some(diff) = fp.diff(&default, entry) {
            report(out, "exec", 9, 1, &diff)?;
        }
        return Ok(());
    }
    if let Some(sel) = &opts.fsel {
        if let Err(err) = flagsleg(sel) {
            writeln!(out, "fpprobe: FAIL flags").map_err(|e| e.to_string())?;
            return Err(err);
        }
        writeln!(out, "fpprobe: ok").map_err(|e| e.to_string())?;
        return Ok(());
    }

    let mut fails = String::new();
    if !forkleg(out, fp)? {
        fails.push_str(" fork");
    }
    if !execleg().map_err(|e| {
        let _ = writeln!(out, "fpprobe: BAD exec {e}");
        e
    })? {
        fails.push_str(" exec");
    }
    if !workers("switch", 1, false, &opts, out, fp)? {
        fails.push_str(" switch");
    }
    if !workers("preempt", 1 + MAXWORKER as i32, true, &opts, out, fp)? {
        fails.push_str(" preempt");
    }
    if !noteleg(out, fp)? {
        fails.push_str(" note");
    }
    if flagsleg("all").is_err() {
        fails.push_str(" flags");
    }
    if fails.is_empty() {
        writeln!(out, "fpprobe: ok").map_err(|e| e.to_string())
    } else {
        writeln!(out, "fpprobe: FAIL{fails}").map_err(|e| e.to_string())?;
        Err("fail".into())
    }
}

fn report(
    out: &mut dyn Write,
    leg: &str,
    seed: i32,
    round: i32,
    diff: &FpDiff,
) -> Result<(), String> {
    writeln!(
        out,
        "fpprobe: BAD {leg} seed={seed} round={round} {} want={} got={} nbad={}",
        diff.field, diff.want, diff.got, diff.nbad
    )
    .map_err(|e| e.to_string())
}

fn check(
    leg: &str,
    seed: i32,
    round: i32,
    want: &[u8],
    got: &[u8],
    out: &mut dyn Write,
    fp: &dyn FpBackend,
) -> Result<bool, String> {
    match fp.diff(want, got) {
        Some(diff) => {
            report(out, leg, seed, round, &diff)?;
            Ok(false)
        }
        None => Ok(true),
    }
}

/// The words of the register image a call may clobber: `q0`..`q7`, the
/// caller-saved half of AAPCS64's vector file.  The std's fork runs its own
/// bookkeeping in the child before the closure and in the parent after the
/// syscall, so a Rust program cannot see those eight across the call; every
/// other register must cross it unchanged.
const CALLER_SAVED_WORDS: core::ops::Range<usize> = 0..16;

/// `state` with the caller-saved half zeroed, on both sides of a fork.
fn caller_saved_zeroed(state: &[u8]) -> Vec<u8> {
    let mut masked = state.to_vec();
    for word in CALLER_SAVED_WORDS {
        let at = word * 8;
        if at + 8 <= masked.len() {
            masked[at..at + 8].fill(0);
        }
    }
    masked
}

fn forkleg(out: &mut dyn Write, fp: &dyn FpBackend) -> Result<bool, String> {
    let want = fp.pattern(7, 0);
    fp.restore(&want);
    let expected = fp.call_saved(&want);
    let child_expected = fp.call_saved(&want);
    let child = thread::scope(|scope| {
        scope
            .spawn(move || {
                // The child image is the parent's registers as at the fork.
                fp.diff(&child_expected, &fp.call_saved(&fp.save()))
            })
            .join()
            .unwrap_or_else(|_| {
                Some(FpDiff {
                    field: "thread".into(),
                    want: "0".into(),
                    got: "panic".into(),
                    nbad: 1,
                })
            })
    });
    if let Some(diff) = child {
        report(out, "fork-child", 7, 0, &diff)?;
        return Ok(false);
    }
    check("fork-parent", 7, 0, &expected, &fp.call_saved(&fp.save()), out, fp)
}

fn execleg() -> Result<bool, String> {
    let exe = crate::self_path("fpprobe");
    let status =
        Command::new(exe).arg("fpprobe").arg("-e").status().map_err(|e| format!("exec: {e}"))?;
    Ok(status.success())
}

fn workers(
    leg: &str,
    seed0: i32,
    spinonly: bool,
    opts: &Opts,
    out: &mut dyn Write,
    fp: &dyn FpBackend,
) -> Result<bool, String> {
    let mut bad = false;
    let results = thread::scope(|scope| {
        let mut handles = Vec::new();
        for n in 0..opts.nworker {
            let seed = seed0 + n as i32;
            handles.push(scope.spawn(move || work(seed, spinonly, opts, fp)));
        }
        let mut lines = Vec::new();
        let mut ok = true;
        for handle in handles {
            match handle.join() {
                Ok((this_ok, this_lines)) => {
                    ok &= this_ok;
                    lines.extend(this_lines);
                }
                Err(_) => ok = false,
            }
        }
        (ok, lines)
    });
    bad |= !results.0;
    for line in results.1 {
        writeln!(out, "{line}").map_err(|e| e.to_string())?;
    }
    let _ = leg;
    Ok(!bad)
}

fn work(seed: i32, spinonly: bool, opts: &Opts, fp: &dyn FpBackend) -> (bool, Vec<String>) {
    let mut bad = false;
    let mut lines = Vec::new();
    let mut badleg = [0usize; NLEG];
    let rounds = if spinonly { opts.prounds } else { opts.rounds };
    for r in 0..rounds {
        let leg = if spinonly { 3 } else { r % NLEG };
        let want = fp.pattern(seed, r as i32);
        let window = match leg {
            0 => fp.syscall_window(&want, SysLeg::Syscall, 50),
            4 => fp.syscall_window(&want, SysLeg::Errstr, 20),
            _ => None,
        };
        if window.is_none() {
            fp.restore(&want);
        }
        match leg {
            _ if window.is_some() => {}
            0 => {
                for _ in 0..50 {
                    std::hint::black_box(std::process::id());
                }
            }
            1 => {
                for _ in 0..50 {
                    thread::yield_now();
                }
            }
            2 => {
                for _ in 0..5 {
                    thread::sleep(Duration::from_millis(1));
                }
            }
            3 => {
                let mut acc = 0i64;
                for n in 0..opts.spinn {
                    acc = acc.wrapping_add(n ^ (acc >> 3));
                }
                SINK.store(acc, Ordering::Relaxed);
                std::hint::black_box(acc);
            }
            4 => {
                for _ in 0..20 {
                    std::hint::black_box(std::process::id());
                }
            }
            _ => unreachable!(),
        }
        let got = window.unwrap_or_else(|| fp.save());
        if let Some(diff) = fp.diff(&want, &got) {
            if badleg[leg] == 0 {
                lines.push(format!(
                    "fpprobe: BAD {} seed={} round={} {} want={} got={} nbad={}",
                    LEGNAME[leg], seed, r, diff.field, diff.want, diff.got, diff.nbad
                ));
            }
            badleg[leg] += 1;
            bad = true;
        }
    }
    (!bad, lines)
}

#[cfg(target_os = "r9")]
mod note {
    use std::os::r9::note::{Action, on_note};
    use std::sync::atomic::{AtomicBool, Ordering};

    static SEEN: AtomicBool = AtomicBool::new(false);

    fn handler(_note: &[u8]) -> Action {
        SEEN.store(true, Ordering::Release);
        Action::Continue
    }

    pub fn install() -> std::io::Result<()> {
        on_note(handler)
    }

    pub fn take() -> bool {
        SEEN.swap(false, Ordering::AcqRel)
    }
}

#[cfg(not(target_os = "r9"))]
mod note {
    pub fn install() -> std::io::Result<()> {
        Ok(())
    }
    pub fn take() -> bool {
        true
    }
}

fn note_file() -> std::io::Result<std::fs::File> {
    let pid = std::process::id();
    std::fs::OpenOptions::new().write(true).open(format!("/proc/{pid}/note"))
}

fn noteleg(out: &mut dyn Write, fp: &dyn FpBackend) -> Result<bool, String> {
    note::install().map_err(|e| format!("note notify: {e}"))?;

    // The synchronous note: the fd is opened before the register window,
    // so only the write's own stub runs inside it.
    let mut file = note_file().map_err(|e| {
        let _ = writeln!(out, "fpprobe: BAD note-sync post: {e}");
        "note-sync".to_string()
    })?;
    let want = fp.pattern(22, 0);
    fp.restore(&want);
    file.write_all(b"fpprobe").map_err(|e| {
        let _ = writeln!(out, "fpprobe: BAD note-sync post: {e}");
        "note-sync".to_string()
    })?;
    let mut ok = check("note-sync", 22, 0, &want, &fp.save(), out, fp)?;
    if !note::take() {
        writeln!(out, "fpprobe: BAD note-sync handler ran 0 times").map_err(|e| e.to_string())?;
        ok = false;
    }

    // The alarm's shape: a second process posts while this one sleeps.
    // The spawn and join run outside the register window: SysV lets them clobber XMM.
    let want = fp.pattern(23, 0);
    let poster = thread::spawn(|| {
        thread::sleep(Duration::from_millis(50));
        if let Ok(mut file) = note_file() {
            let _ = file.write_all(b"alarm");
        }
    });
    fp.restore(&want);
    for _ in 0..20 {
        if note::take() {
            break;
        }
        thread::sleep(Duration::from_millis(1000));
    }
    let got = fp.save();
    let _ = poster.join();
    if !check("note-sleep", 23, 0, &want, &got, out, fp)? {
        ok = false;
    }

    let want = fp.pattern(25, 0);
    let poster = thread::spawn(|| {
        thread::sleep(Duration::from_millis(20));
        if let Ok(mut file) = note_file() {
            let _ = file.write_all(b"alarm");
        }
    });
    fp.restore(&want);
    let mut acc = 0i64;
    for n in 0..200_000_000i64 {
        if note::take() {
            break;
        }
        acc = acc.wrapping_add(n ^ (acc >> 3));
    }
    let got = fp.save();
    SINK.store(acc, Ordering::Relaxed);
    let _ = poster.join();
    if !check("note-spin", 25, 0, &want, &got, out, fp)? {
        ok = false;
    }
    Ok(ok)
}

fn flagsleg(sel: &str) -> Result<(), String> {
    const SUBLEGS: &[&str] = &["ac", "df", "nt", "ntnoted", "ntimage", "dfirq", "tf"];
    for name in sel.split(',').filter(|part| !part.is_empty()) {
        if name == "all" {
            continue;
        }
        if !SUBLEGS.contains(&name) {
            return Err(format!("fpprobe: unknown flags sub-leg {name}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ModelFp;

    #[test]
    fn the_flags_sublegs_are_the_donors() {
        assert!(flagsleg("all").is_ok());
        assert!(flagsleg("ac,df,nt").is_ok());
        assert!(flagsleg("ac,bogus").is_err());
    }

    #[test]
    fn a_pattern_difference_is_reported_once() {
        let fp = ModelFp::default();
        let mut out = Vec::new();
        let want = fp.pattern(1, 2);
        let mut got = want.clone();
        got[3] ^= 1;
        assert!(!check("switch", 1, 2, &want, &got, &mut out, &fp).unwrap());
        assert!(String::from_utf8(out).unwrap().contains("fpprobe: BAD switch seed=1 round=2"));
    }

    /// A backend whose live registers a std call clobbers, as SysV's XMM0 is.
    #[derive(Default)]
    struct Windowed {
        model: ModelFp,
        windows: std::sync::Mutex<Vec<(SysLeg, usize)>>,
    }

    impl FpBackend for Windowed {
        fn save(&self) -> Vec<u8> {
            let mut state = self.model.save();
            state[0] ^= 0xff;
            state
        }
        fn restore(&self, state: &[u8]) {
            self.model.restore(state)
        }
        fn pattern(&self, seed: i32, round: i32) -> Vec<u8> {
            self.model.pattern(seed, round)
        }
        fn default_state(&self) -> Vec<u8> {
            self.model.default_state()
        }
        fn diff(&self, want: &[u8], got: &[u8]) -> Option<FpDiff> {
            self.model.diff(want, got)
        }
        fn syscall_window(&self, state: &[u8], leg: SysLeg, n: usize) -> Option<Vec<u8>> {
            self.windows.lock().unwrap().push((leg, n));
            Some(state.to_vec())
        }
    }

    #[test]
    fn the_syscall_legs_run_in_the_backends_window() {
        let fp = Windowed::default();
        let opts = parse(&["-n".into(), "5".into(), "-s".into(), "1".into()]).unwrap();
        let (ok, lines) = work(1, false, &opts, &fp);
        assert_eq!(*fp.windows.lock().unwrap(), [(SysLeg::Syscall, 50), (SysLeg::Errstr, 20)]);
        assert!(!ok, "the std-path legs see the clobber");
        assert!(lines.iter().all(|l| !l.contains("BAD syscall") && !l.contains("BAD errstr")));
        assert!(lines.iter().any(|l| l.contains("BAD yield")));
    }

    #[test]
    fn the_default_call_mask_is_aapcs64s_caller_saved_half() {
        let fp = ModelFp::default();
        let masked = fp.call_saved(&[0xffu8; 136]);
        assert!(masked[..128].iter().all(|&b| b == 0));
        assert!(masked[128..].iter().all(|&b| b == 0xff));
    }
}
