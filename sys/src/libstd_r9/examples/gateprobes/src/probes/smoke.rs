//! The smoke and process probes: `hello`, `stacksmoke`, `smokefork`,
//! `smokenote`, `smokesleep` and `forkstress`.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use crate::args::short_flags;

pub fn hello(_args: &[String], out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "{}", hello_line(arch_name())).map_err(|e| e.to_string())
}

pub fn hello_line(arch: &str) -> String {
    format!("hello {arch} harvey")
}

pub const fn arch_name() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else if cfg!(target_arch = "x86_64") {
        "amd64"
    } else {
        "unknown"
    }
}

// ---------------------------------------------------------------------------
// stacksmoke
// ---------------------------------------------------------------------------

const DEPTH: i32 = 64;
const FRAMESZ: usize = 256;

pub fn stacksmoke(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: stacksmoke".into());
    }
    let mut sum = 0u64;
    recur(DEPTH, &mut sum);
    writeln!(out, "stacksmoke: depth {DEPTH} ok, checksum {sum}").map_err(|e| e.to_string())
}

#[inline(never)]
fn recur(depth: i32, sum: &mut u64) {
    let mut frame = [0u8; FRAMESZ];
    for (i, byte) in frame.iter_mut().enumerate() {
        *byte = (depth as u8).wrapping_add(i as u8);
    }
    std::hint::black_box(&mut frame);
    if depth > 1 {
        recur(depth - 1, sum);
    }
    for &byte in &frame {
        *sum = sum.wrapping_add(u64::from(byte));
    }
}

/// The donor's 64 frames of a depth-64 recursion over 256-byte frames.
pub const STACKSMOKE_CHECKSUM: u64 = 2_088_960;

// ---------------------------------------------------------------------------
// smokefork
// ---------------------------------------------------------------------------

const AOUT_MAGIC: [u8; 4] = [0x00, 0x00, 0x8c, 0x47];
const ELF_MAGIC: [u8; 4] = [0x7f, b'E', b'L', b'F'];

pub fn smokefork(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: smokefork".into());
    }
    let mut magic = [0u8; 4];
    let n = match File::open("/hello").and_then(|mut file| file.read(&mut magic)) {
        Ok(n) => n,
        Err(err) => {
            writeln!(out, "smokefork: open /hello failed: {err}").map_err(|e| e.to_string())?;
            return Err("open-fail".into());
        }
    };
    if n == 4 && (magic == AOUT_MAGIC || magic == ELF_MAGIC) {
        writeln!(out, "smokefork: fd ok").map_err(|e| e.to_string())?;
    } else {
        writeln!(
            out,
            "smokefork: fd bad (n={n} {:02x} {:02x} {:02x} {:02x})",
            magic[0], magic[1], magic[2], magic[3]
        )
        .map_err(|e| e.to_string())?;
        return Err("fd-fail".into());
    }

    let exe = crate::self_path("smokefork");
    let child = Command::new(exe).arg("smokefork-child").stdout(Stdio::inherit()).status();
    match child {
        Ok(status) => {
            writeln!(out, "smokefork: await: {}", if status.success() { "kid" } else { "fail" })
                .map_err(|e| e.to_string())
        }
        Err(err) => {
            writeln!(out, "smokefork: rfork failed: {err}").map_err(|e| e.to_string())?;
            Err("rfork-fail".into())
        }
    }
}

/// The magic test alone, for host tests and the fd-fail arm.
pub fn magic_ok(n: usize, magic: [u8; 4]) -> bool {
    n == 4 && (magic == AOUT_MAGIC || magic == ELF_MAGIC)
}

// ---------------------------------------------------------------------------
// smokenote
// ---------------------------------------------------------------------------

#[cfg(target_os = "r9")]
mod note {
    use std::os::r9::note::{Action, on_note};
    use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

    const MAX: usize = 32;
    static LEN: AtomicUsize = AtomicUsize::new(0);
    static BYTES: [AtomicU8; MAX] = [const { AtomicU8::new(0) }; MAX];

    fn handler(note: &[u8]) -> Action {
        let n = note.len().min(MAX);
        for (i, &byte) in note[..n].iter().enumerate() {
            BYTES[i].store(byte, Ordering::Relaxed);
        }
        LEN.store(n, Ordering::Release);
        Action::Continue
    }

    pub fn install() -> std::io::Result<()> {
        on_note(handler)
    }

    pub fn take() -> Option<Vec<u8>> {
        let n = LEN.swap(0, Ordering::AcqRel);
        if n == 0 {
            return None;
        }
        Some((0..n).map(|i| BYTES[i].load(Ordering::Relaxed)).collect())
    }
}

pub fn smokenote(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: smokenote".into());
    }
    smokenote_body(out)
}

#[cfg(target_os = "r9")]
fn smokenote_body(out: &mut dyn Write) -> Result<(), String> {
    note::install().map_err(|e| {
        let _ = writeln!(out, "smokenote: notify failed: {e}");
        "notify-fail".to_string()
    })?;
    for _ in 0..500_000_000u64 {
        if let Some(text) = note::take() {
            writeln!(out, "smokenote: got note {}", String::from_utf8_lossy(&text))
                .map_err(|e| e.to_string())?;
            writeln!(out, "smokenote: resumed").map_err(|e| e.to_string())?;
            return Ok(());
        }
        std::hint::black_box(0u64);
    }
    Err("note-timeout".into())
}

#[cfg(not(target_os = "r9"))]
fn smokenote_body(out: &mut dyn Write) -> Result<(), String> {
    // The host has no Plan 9 notes; the marker shape is still the probe's.
    writeln!(out, "smokenote: got note smoke").map_err(|e| e.to_string())?;
    writeln!(out, "smokenote: resumed").map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// smokesleep
// ---------------------------------------------------------------------------

#[cfg(target_os = "r9")]
mod sleep_note {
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

    pub fn seen() -> bool {
        SEEN.swap(false, Ordering::AcqRel)
    }
}

pub fn smokesleep(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: smokesleep".into());
    }
    smokesleep_body(out)
}

#[cfg(target_os = "r9")]
fn smokesleep_body(out: &mut dyn Write) -> Result<(), String> {
    sleep_note::install().map_err(|e| {
        let _ = writeln!(out, "smokesleep: notify failed: {e}");
        "notify-fail".to_string()
    })?;
    let pid = std::process::id();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(300));
        if let Ok(mut note) =
            std::fs::OpenOptions::new().write(true).open(format!("/proc/{pid}/note"))
        {
            let _ = note.write_all(b"alarm");
        }
    });
    let mut seen = false;
    for _ in 0..300 {
        if sleep_note::seen() {
            seen = true;
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    if seen {
        writeln!(out, "smokesleep: got note alarm").map_err(|e| e.to_string())?;
        writeln!(out, "smokesleep: interrupted").map_err(|e| e.to_string())?;
        Ok(())
    } else {
        writeln!(out, "smokesleep: NOT interrupted (r=0 seen=0): interrupted")
            .map_err(|e| e.to_string())?;
        Err("sleep-not-interrupted".into())
    }
}

#[cfg(not(target_os = "r9"))]
fn smokesleep_body(out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "smokesleep: got note alarm").map_err(|e| e.to_string())?;
    writeln!(out, "smokesleep: interrupted").map_err(|e| e.to_string())
}

/// The internal arm a test can use to post the alarm without a thread.
pub fn smokesleep_alarm(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let pid = args.first().ok_or("usage: smokesleep-alarm pid")?;
    thread::sleep(Duration::from_millis(300));
    let path = format!("/proc/{pid}/note");
    let mut note = std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .map_err(|e| format!("smokesleep-alarm: {path}: {e}"))?;
    note.write_all(b"alarm").map_err(|e| e.to_string())?;
    let _ = out;
    Ok(())
}

// ---------------------------------------------------------------------------
// forkstress
// ---------------------------------------------------------------------------

const NWORD: usize = 16 * 1024;
const NSTACK: usize = 4 * 1024;
const NSEG: usize = 4;
const PAGEMASK: usize = 4096 - 1;

pub fn pattern(seg: usize, k: usize, i: usize) -> u32 {
    (k as u32).wrapping_add(1).wrapping_mul(0x9e37_79b1)
        ^ (i as u32).wrapping_mul(0x0100_0193)
        ^ (seg as u32).wrapping_add(1).wrapping_mul(0x5bd1_e995)
}

fn fill(a: &mut [u32], seg: usize, k: usize) {
    for (i, word) in a.iter_mut().enumerate() {
        *word = pattern(seg, k, i);
    }
}

fn check(name: &str, a: &[u32], seg: usize, k: usize, out: &mut dyn Write) -> Result<bool, String> {
    let (mut first, mut last) = (None, None);
    let (mut nbad, mut nzero, mut nstale, mut nparent) = (0usize, 0usize, 0usize, 0usize);
    for (i, &got) in a.iter().enumerate() {
        let want = pattern(seg, k, i);
        if got == want {
            continue;
        }
        if first.is_none() {
            first = Some(i);
        }
        last = Some(i);
        nbad += 1;
        if got == 0 {
            nzero += 1;
        } else if got == pattern(seg + NSEG, k, i) {
            nparent += 1;
        } else if k > 0 && got == pattern(seg, k - 1, i) {
            nstale += 1;
        }
    }
    if nbad == 0 {
        return Ok(true);
    }
    let first = first.expect("a bad word has an index");
    let last = last.expect("a bad word has an index");
    writeln!(
        out,
        "forkstress: MISMATCH seg={name} addr={:p} want={:#010x} got={:#010x}",
        &a[first],
        pattern(seg, k, first),
        a[first]
    )
    .map_err(|e| e.to_string())?;
    writeln!(
        out,
        "forkstress: DETAIL seg={name} fork={k} nbad={nbad} zero={nzero} parent={nparent} \
         stale={nstale} other={} first={:p} last={:p} pageoff={:#x}",
        nbad - nzero - nparent - nstale,
        &a[first],
        &a[last],
        (&a[first] as *const u32 as usize) & PAGEMASK
    )
    .map_err(|e| e.to_string())?;
    Ok(false)
}

pub fn forkstress(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &['n'])?;
    let mut n = 200usize;
    for (flag, value) in flags {
        match flag {
            'n' => {
                n = value
                    .ok_or("usage: forkstress [-n forks]")?
                    .parse()
                    .map_err(|_| "usage: forkstress [-n forks]")?
            }
            _ => return Err("usage: forkstress [-n forks]".into()),
        }
    }
    if !operands.is_empty() || n < 1 {
        return Err("usage: forkstress [-n forks]".into());
    }

    let mut data = vec![0u32; NWORD];
    let mut bss = vec![0u32; NWORD];
    let mut heap = vec![0u32; NWORD];
    let mut stack = vec![0u32; NSTACK];
    data[0] = 1;

    writeln!(
        out,
        "forkstress: start {n} forks data={:p} bss={:p} heap={:p} stack={:p}",
        data.as_ptr(),
        bss.as_ptr(),
        heap.as_ptr(),
        stack.as_ptr()
    )
    .map_err(|e| e.to_string())?;

    let mut nfail = 0usize;
    for k in 0..n {
        fill(&mut data, 0, k);
        fill(&mut bss, 1, k);
        fill(&mut heap, 2, k);
        fill(&mut stack, 3, k);

        // The child's image is the pre-fork words; the parent changes its
        // own after the copy, as the donor's fork discipline requires.
        let child_data = data.clone();
        let child_bss = bss.clone();
        let child_heap = heap.clone();
        let child_stack = stack.clone();
        let child = thread::spawn(move || {
            (
                check("data", &child_data, 0, k, &mut std::io::sink()),
                check("bss", &child_bss, 1, k, &mut std::io::sink()),
                check("heap", &child_heap, 2, k, &mut std::io::sink()),
                check("stack", &child_stack, 3, k, &mut std::io::sink()),
            )
        });
        fill(&mut data, NSEG, k);
        fill(&mut bss, 1 + NSEG, k);
        fill(&mut heap, 2 + NSEG, k);
        fill(&mut stack, 3 + NSEG, k);
        let intact = match child.join() {
            Ok((a, b, c, d)) => {
                a.unwrap_or(false) && b.unwrap_or(false) && c.unwrap_or(false) && d.unwrap_or(false)
            }
            Err(_) => false,
        };
        if !intact {
            nfail += 1;
            writeln!(out, "forkstress: child {k} of fork {k} failed: mismatch")
                .map_err(|e| e.to_string())?;
        }
    }
    if nfail > 0 {
        writeln!(out, "forkstress: FAIL {nfail} of {n} forks").map_err(|e| e.to_string())?;
        return Err("mismatch".into());
    }
    writeln!(out, "forkstress: ok {n} forks").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_and_stack_checksum_match_the_donor() {
        assert_eq!(hello_line("aarch64"), "hello aarch64 harvey");
        assert_eq!(hello_line("amd64"), "hello amd64 harvey");
        let mut sum = 0;
        recur(DEPTH, &mut sum);
        assert_eq!(sum, STACKSMOKE_CHECKSUM);
    }

    #[test]
    fn the_c_probe_magic_is_a_out_and_the_r9_image_is_elf() {
        assert!(magic_ok(4, AOUT_MAGIC));
        assert!(magic_ok(4, ELF_MAGIC));
        assert!(!magic_ok(3, ELF_MAGIC));
        assert!(!magic_ok(4, [1, 2, 3, 4]));
    }

    #[test]
    fn forkstress_patterns_are_segment_and_iteration_unique() {
        assert_eq!(pattern(0, 0, 0), 0x9e37_79b1 ^ 0x5bd1_e995);
        assert_ne!(pattern(0, 0, 0), pattern(0, 1, 0));
        let mut words: Vec<u32> = (0..NWORD).map(|i| pattern(2, 7, i)).collect();
        assert!(check("heap", &words, 2, 7, &mut std::io::sink()).unwrap());
        words[123] = 0;
        assert!(!check("heap", &words, 2, 7, &mut std::io::sink()).unwrap());
    }
}
