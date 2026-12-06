//! `alloctest` — `std::alloc`'s large buffers on r9 (plan 09-17, STD-06),
//! the std gate's allocator leg.  A layout of two mebibytes or more is
//! whole pages of one `shared` segment the std attaches at its first
//! allocation, and everything else is dlmalloc over the break
//! (`sys/src/libstd_r9/overlay/files/std/src/sys/alloc/r9.rs`).
//!
//! Every check is a step in one sequence and names itself:
//! `alloctest: ok <name>`.  The first failure ends the program —
//! `alloctest: FAIL <name>: <what>`, exit 1 — and `alloctest: PASS <n>
//! checks` is the last line.  `/bin/alloctest <name>` runs that one check
//! (a hunt's, and the RED runs of the plan's record).
//!
//! What is checked — against the kernel's own account of its frames,
//! `#c/swap`'s `<used>/<total> user` line (cons(3): every frame of the
//! pool that is not free, the kernel's page tables among them):
//!
//!   * `fork-cost` — a child is forked and exec'd nine times with no
//!     large buffer alive and nine times with 64 MiB of them written
//!     through: the two medians are printed, and the second is under four
//!     times the first (a fork copies the break's pages, about a
//!     millisecond a mebibyte, and shares the segment's).  It runs first,
//!     while nothing large is resident: the break never gives a page
//!     back, so on an allocator of the break's alone a later "without"
//!     would still hold every buffer the checks before it freed;
//!   * `realloc-grow` — a large buffer grows in place from the segment's
//!     untouched tail, its bytes kept;
//!   * `realloc-neighbour` — and over the freed span after it;
//!   * `realloc-shrink` — and is cut in place, the pages cut off going
//!     back to the kernel;
//!   * `zero-fresh` — a large zeroed buffer reads as zeros;
//!   * `released` — the pages of a large buffer written through are the
//!     kernel's again as soon as it is freed (the break never gives a page
//!     back);
//!   * `zero-again` — the same size taken again reads as zeros;
//!   * `above-stacks` — a large buffer stands above a thread's stack: it
//!     is the segment's, where the heap stands below every stack;
//!   * `threads` — four threads write a large buffer each and a fifth
//!     reads every byte of each: the segment is in every thread's page
//!     tables;
//!   * `realloc-cross` — a buffer of the heap's grown past the threshold
//!     and cut back under it keeps its bytes;
//!   * `align-fallback` — a layout aligned above the page is served too;
//!   * `table-full` — more large buffers alive at once than the segment
//!     keeps spans (1,025, untouched but one byte each): every one is
//!     served — the last by the heap — and written, and the pages of the
//!     buffers go back at the free (the page tables the kernel built for
//!     them are its until the segment goes).
//!
//! Lines that begin `alloctest: measured` are readings for the record.

use std::fs;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The allocator's threshold, as the floor names it (`alloc/r9.rs`,
/// `LARGE`): a layout of this many bytes or more is the segment's.
const LARGE: usize = 2 * 1024 * 1024;
/// The spans the segment keeps, as the floor names it (`SPANS`).
const SPANS: usize = 1024;

const MIB: usize = 1024 * 1024;
const PAGE: u64 = 4096;

fn want(ok: bool, what: String) -> R {
    if ok { Ok(()) } else { Err(what) }
}

/// The frames the kernel holds, and all it has for them: `#c/swap`'s
/// `<used>/<total> user` line.
fn user_pages() -> Result<u64, String> {
    let text = fs::read_to_string("#c/swap").map_err(|e| format!("#c/swap: {e}"))?;
    let line = text
        .lines()
        .find(|line| line.ends_with(" user"))
        .ok_or_else(|| "#c/swap holds no `user` line".to_string())?;
    let (used, _) = line.split_once('/').ok_or_else(|| format!("the line is {line:?}"))?;
    used.parse().map_err(|_| format!("the line is {line:?}"))
}

/// A large buffer of `bytes`, every byte `mark`.
fn filled(bytes: usize, mark: u8) -> Vec<u8> {
    vec![mark; bytes]
}

/// The median of `n` spawns of a small program: the fork, the exec, and
/// the wait for it to end.
fn spawn_median(n: usize) -> Result<Duration, String> {
    let mut times = Vec::with_capacity(n);
    for _ in 0..n {
        let t0 = Instant::now();
        let mut child = Command::new("/bin/rhello")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("the spawn: {e}"))?;
        times.push(t0.elapsed());
        child.wait().map_err(|e| format!("the wait: {e}"))?;
    }
    times.sort();
    Ok(times[n / 2])
}

/// `fork-cost`: with 64 MiB of large buffers alive and without.
fn fork_cost() -> R {
    const SPAWNS: usize = 9;
    let without = spawn_median(SPAWNS)?;
    let v = filled(64 * MIB, 0x33);
    let with = spawn_median(SPAWNS)?;
    drop(v);
    let ratio = with.as_secs_f64() / without.as_secs_f64().max(0.000_001);
    println!(
        "alloctest: measured the median of {SPAWNS} spawns at {with:?} with 64 MiB of large buffers alive and {without:?} without, {ratio:.1} times"
    );
    want(
        ratio <= 4.0,
        format!(
            "a spawn with the buffers alive took {with:?} and one without {without:?}: {ratio:.1} times"
        ),
    )
}

/// `realloc-grow`: in place from the untouched tail.  It is the segment's
/// first buffer, so that nothing but the tail follows it.
fn realloc_grow() -> R {
    let mut v = filled(4 * MIB, 0x11);
    let before = v.as_ptr();
    v.reserve_exact(4 * MIB);
    let after = v.as_ptr();
    println!(
        "alloctest: measured a 4 MiB buffer grown to 8 MiB stands at {before:p}, then at {after:p}"
    );
    want(
        before == after,
        format!("a 4 MiB buffer grown to 8 MiB moved from {before:p} to {after:p}"),
    )?;
    want(v.iter().all(|&b| b == 0x11), "the bytes of a buffer grown in place changed".to_string())
}

/// `realloc-neighbour`: over the span a freed buffer left after it.
fn realloc_neighbour() -> R {
    let mut a = filled(2 * MIB, 0x21);
    let pa = a.as_ptr();
    let b = filled(2 * MIB, 0x22);
    let _keep_after = filled(2 * MIB, 0x23);
    drop(b);
    a.reserve_exact(2 * MIB);
    println!(
        "alloctest: measured a 2 MiB buffer grown over its freed neighbour stands at {pa:p}, then at {:p}",
        a.as_ptr()
    );
    want(
        a.as_ptr() == pa,
        format!(
            "a 2 MiB buffer grown over its freed neighbour moved from {pa:p} to {:p}",
            a.as_ptr()
        ),
    )?;
    want(
        a[..2 * MIB].iter().all(|&b| b == 0x21),
        "the bytes of a buffer grown over a freed neighbour changed".to_string(),
    )?;
    // The pages taken over were the neighbour's, given back: they read as
    // zeros until they are written.
    want(
        a[2 * MIB..].iter().all(|&b| b == 0),
        "the pages grown over read as something but zeros".to_string(),
    )
}

/// `realloc-shrink`: cut in place, the pages cut off the kernel's again.
fn realloc_shrink() -> R {
    let mut a = filled(4 * MIB, 0x31);
    let pa = a.as_ptr();
    let before = user_pages()?;
    a.truncate(3 * MIB);
    a.shrink_to_fit();
    let after_pages = user_pages()?;
    let gave = before.saturating_sub(after_pages);
    println!(
        "alloctest: measured a 4 MiB buffer cut to 3 MiB stands at {pa:p}, then at {:p}, and gave back {gave} pages (the kernel's user pages {before} then {after_pages})",
        a.as_ptr()
    );
    want(
        a.as_ptr() == pa,
        format!("a 4 MiB buffer cut to 3 MiB moved from {pa:p} to {:p}", a.as_ptr()),
    )?;
    want(a.iter().all(|&b| b == 0x31), "the bytes of a buffer cut in place changed".to_string())?;
    // A mebibyte is 256 pages; the kernel's own activity is allowed the rest.
    want(
        before >= 256 && after_pages <= before - 192,
        format!("the pages cut off stayed: user pages {before} then {after_pages}"),
    )
}

/// `zero-fresh`.
fn zero_fresh() -> R {
    let z = vec![0u8; 3 * MIB];
    want(z.iter().all(|&b| b == 0), "a large zeroed buffer read as something but zeros".to_string())
}

/// `released`.
fn released() -> R {
    const MEBIBYTES: u64 = 32;
    let pages = MEBIBYTES * MIB as u64 / PAGE;
    let before = user_pages()?;
    let v = filled(32 * MIB, 0xAB);
    let during = user_pages()?;
    drop(v);
    let after = user_pages()?;
    let gave = during.saturating_sub(after);
    println!(
        "alloctest: measured a 32 MiB buffer freed gave back {gave} of the {} pages it took (the kernel's user pages {before}, {during}, {after})",
        during.saturating_sub(before)
    );
    want(
        during >= before + pages - pages / 8,
        format!(
            "a buffer written through raised the user pages from {before} to {during}, want {pages} more"
        ),
    )?;
    // The kernel's own activity is allowed an eighth of the buffer.
    want(
        after <= before + pages / 8,
        format!("the pages of a freed buffer stayed the kernel's: {before}, {during}, {after}"),
    )
}

/// `zero-again`.
fn zero_again() -> R {
    let v = filled(32 * MIB, 0xCD);
    drop(v);
    let w = vec![0u8; 32 * MIB];
    let after = user_pages()?;
    println!(
        "alloctest: measured a 32 MiB zeroed buffer taken over a freed one, the kernel's user pages at {after}"
    );
    want(
        w.iter().all(|&b| b == 0),
        "a large zeroed buffer taken over a freed one read as something but zeros".to_string(),
    )
}

/// `above-stacks`.
fn above_stacks() -> R {
    let (tx, rx) = mpsc::channel();
    let holder = thread::spawn(move || {
        let local = 0u8;
        tx.send(&local as *const u8 as usize).expect("the stack's address");
        thread::sleep(Duration::from_millis(200));
    });
    let stack_at = rx.recv().map_err(|_| "the thread's stack address never came".to_string())?;
    let v = vec![0u8; LARGE];
    let big_at = v.as_ptr() as usize;
    println!(
        "alloctest: measured a large buffer at {big_at:#x} and a thread's stack at {stack_at:#x}"
    );
    holder.join().map_err(|_| "the holder thread panicked".to_string())?;
    want(
        big_at > stack_at,
        format!("a large buffer at {big_at:#x} is not above a thread's stack at {stack_at:#x}"),
    )
}

/// `threads`: four writers, one reader, every byte.
fn threads() -> R {
    const WRITERS: u8 = 4;
    let (tx, rx) = mpsc::channel::<(u8, Vec<u8>)>();
    let reader = thread::spawn(move || {
        for (mark, v) in rx {
            if !v.iter().all(|&b| b == mark) {
                return Err(format!(
                    "a buffer another thread wrote as {mark:#x} read as something else"
                ));
            }
        }
        Ok(())
    });
    let writers: Vec<_> = (0..WRITERS)
        .map(|i| {
            let tx = tx.clone();
            thread::spawn(move || {
                tx.send((0x40 + i, filled(4 * MIB, 0x40 + i))).expect("the buffer")
            })
        })
        .collect();
    drop(tx);
    for w in writers {
        w.join().map_err(|_| "a writer thread panicked".to_string())?;
    }
    reader.join().map_err(|_| "the reader thread panicked".to_string())?
}

/// `realloc-cross`.
fn realloc_cross() -> R {
    let head: Vec<u8> = (0..MIB).map(|i| i as u8).collect();
    let mut v = head.clone();
    let before = v.as_ptr();
    v.resize(3 * MIB, 0x5A);
    let grown = v.as_ptr();
    println!(
        "alloctest: measured a 1 MiB buffer of the heap's grown to 3 MiB stands at {before:p}, then at {grown:p}"
    );
    let kept = v[..MIB] == head[..] && v[MIB..].iter().all(|&b| b == 0x5A);
    v.truncate(1024);
    v.shrink_to_fit();
    let cut_kept = v[..] == head[..1024];
    want(
        kept && cut_kept,
        "the bytes of a buffer grown past the threshold and cut under it changed".to_string(),
    )
}

/// A layout aligned above the page: the heap's, aligned within its chunk.
#[repr(align(65536))]
struct Aligned([u8; LARGE]);

/// `align-fallback`.
fn align_fallback() -> R {
    let boxed: Box<[Aligned]> = Box::new([Aligned([0x77; LARGE])]);
    let v = boxed.into_vec();
    let at = v.as_ptr() as usize;
    println!("alloctest: measured a 2 MiB layout aligned to 64 KiB stands at {at:#x}");
    want(
        at % 65536 == 0 && v[0].0.iter().all(|&b| b == 0x77),
        "a layout aligned above the page was not served aligned and whole".to_string(),
    )
}

/// `table-full`: one buffer more than the segment keeps spans, each the
/// threshold's size and none touched but its first byte.
fn table_full() -> R {
    let before = user_pages()?;
    let mut kept = Vec::new();
    for i in 0..=SPANS {
        let mut v = Vec::new();
        v.try_reserve_exact(LARGE).map_err(|_| {
            format!("buffer {i} of {}: no large buffer could be reserved", SPANS + 1)
        })?;
        kept.push(v);
    }
    let reserved = user_pages()?;
    for (i, v) in kept.iter_mut().enumerate() {
        v.push(i as u8);
    }
    let all = kept.iter().enumerate().all(|(i, v)| v[0] == (i as u8));
    let live = user_pages()?;
    drop(kept);
    let after = user_pages()?;
    let took = live.saturating_sub(reserved);
    let gave = live.saturating_sub(after);
    println!(
        "alloctest: measured {} large buffers: the kernel's user pages {before} before, {reserved} with every buffer reserved untouched, {live} with one byte of each written ({took} for their pages), and {after} once freed ({gave} given back)",
        SPANS + 1
    );
    want(all, "a byte written into a large buffer read back as another".to_string())?;
    // Reserving takes no frame; the one buffer past the table is the
    // heap's, and the break maps its two mebibytes as it is asked for.
    want(
        reserved <= before + 2 * (LARGE as u64 / PAGE) + 64,
        format!(
            "reserving {} buffers untouched cost the kernel {} frames from {before}",
            SPANS + 1,
            reserved.saturating_sub(before)
        ),
    )?;
    // A page touched alone in a 2 MiB window costs the kernel its
    // page-table page too: two frames for one, for most of them.
    want(
        took >= (SPANS as u64 + 1) * 3 / 2,
        format!(
            "a byte written into each of {} buffers took the kernel {took} frames only",
            SPANS + 1
        ),
    )?;
    // The buffers' pages go back at the free; the page tables stay the
    // kernel's until the segment goes.
    want(
        gave >= (SPANS as u64 + 1) - (SPANS as u64 + 1) / 8,
        format!("freeing {} buffers gave the kernel {gave} frames back only", SPANS + 1),
    )
}

fn main() {
    let only = std::env::args().nth(1);
    println!("alloctest: std::alloc's large buffers over a shared segment");
    let checks: [(&str, fn() -> R); 12] = [
        ("fork-cost", fork_cost),
        ("realloc-grow", realloc_grow),
        ("realloc-neighbour", realloc_neighbour),
        ("realloc-shrink", realloc_shrink),
        ("zero-fresh", zero_fresh),
        ("released", released),
        ("zero-again", zero_again),
        ("above-stacks", above_stacks),
        ("threads", threads),
        ("realloc-cross", realloc_cross),
        ("align-fallback", align_fallback),
        ("table-full", table_full),
    ];
    let mut passed = 0;
    for (name, check) in checks {
        if only.as_deref().is_some_and(|want| want != name) {
            continue;
        }
        match check() {
            Ok(()) => {
                println!("alloctest: ok {name}");
                passed += 1;
            }
            Err(what) => {
                println!("alloctest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
    }
    println!("alloctest: PASS {passed} checks");
}
