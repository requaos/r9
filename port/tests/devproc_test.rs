//! devproc tests (05-09, D-09's ps(1) data source + init's ctl write).
//!
//! The /proc root's directory read carries one stat(5) wire entry per
//! live pid, named by the decimal pid — ps's `chdir("/proc")` +
//! `open(".")` + dirreadall shape (sys/src/cmd/ps.c:33-45).  The per-pid
//! directory listing carries args/ctl/note/status.  The status read
//! emits ≥12 whitespace-separated fields in devproc.c's order
//! (ps.c:75-87's tokenizer contract).  The args read serves the exact
//! argv recorded at exec (EMPTY for a never-exec'd pid, never garbage).
//! The ctl write parses + records "pri N" (an unknown verb errors
//! loudly).  And the 04-08 note path is pinned unregressed (Pitfall 5 —
//! postnote(PNPROC) must keep working byte-identically).
//!
//! The scripted-hooks idiom follows devcons_test.rs/devpipe_test.rs:
//! the set-once hooks are installed by ONE test; the fake proc table is
//! a host-side Vec the hooks read/write (the arch side's PROC_TABLE
//! stands in — the dependency-inversion idiom keeps the port crate
//! arch-free).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Mutex;

use port::dat::{OREAD, OWRITE};
use port::devproc::{self, ProcHooks, ProcInfo};

// ---------------------------------------------------------------------------
// A counting global allocator: per-thread, so parallel tests cannot pollute
// the count (aead_tlv.rs's).  A status or args file's stat and read leave it
// unchanged: the arch side lends the name and the arguments, and devproc
// copies them into the caller's buffer.
// ---------------------------------------------------------------------------

thread_local! {
    static ALLOCATIONS: Cell<usize> = const { Cell::new(0) };
}

fn bump() {
    let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

fn allocations() -> usize {
    ALLOCATIONS.try_with(Cell::get).unwrap_or(0)
}

struct CountingAllocator;

// SAFETY: every method forwards to `System`, the allocator this wrapper
// replaces, with the same layout and pointer contract; the counter is a
// thread-local `Cell`, which never allocates.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: `layout` is forwarded unchanged to `System::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr`/`layout` are the pair `alloc` returned to us.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        // SAFETY: `ptr`/`layout` come from this allocator and `new_size` is
        // forwarded unchanged to `System::realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        // SAFETY: `layout` is forwarded unchanged to `System::alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

/// The fake proc table (the arch PROC_TABLE's stand-in).  `argv` is the
/// exec-recorded NUL-joined shape (proc.rs's Proc.argv); pid 4 never
/// exec'd, so its argv is EMPTY.
struct FakeProc {
    pid: u64,
    name: &'static str,
    state: &'static str,
    argv: Vec<u8>,
    pri: u32,
}
static PROCS: Mutex<Vec<FakeProc>> = Mutex::new(Vec::new());
/// Recorded note posts (the 04-08 path's unregression pin).
static NOTES: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());

fn hook_list() -> Vec<u64> {
    PROCS.lock().unwrap().iter().map(|p| p.pid).collect()
}

/// Lend the fake table's entry (the arch hook's contract: the slices are
/// good only inside the call); false for a pid that is not there.
fn hook_info(pid: u64, lend: &mut dyn FnMut(ProcInfo<'_>)) -> bool {
    let procs = PROCS.lock().unwrap();
    let Some(p) = procs.iter().find(|p| p.pid == pid) else {
        return false;
    };
    let user: &[u8] = if p.pid == 3 { b"ada" } else { b"glenda" };
    lend(ProcInfo { name: p.name.as_bytes(), user, state: p.state, args: &p.argv, pri: p.pri });
    true
}

/// The pids a `kill` ctl write reached.
static KILLED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

fn hook_kill(pid: u64) -> port::Result<()> {
    if !PROCS.lock().unwrap().iter().any(|p| p.pid == pid) {
        return Err("devproc: no such process");
    }
    KILLED.lock().unwrap().push(pid);
    Ok(())
}

/// pid 2's mount table: `#c` before /dev, then a pipe after it.
fn hook_ns(pid: u64, lend: &mut dyn FnMut(&port::pgrp::Pgrp, &[u8])) -> bool {
    use port::dat::{Chan, DEV_CONS, DEV_PIPE, DEV_ROOT, Qid};
    use port::pgrp::{MAFTER, MBEFORE, Pgrp};
    if pid != 2 {
        return false;
    }
    let dir = |dev, path| Chan::new(dev, Qid { path, vers: 0, typ: 0x80 }, 0);
    let mut dev = dir(DEV_ROOT, 5);
    dev.path = b"/dev".to_vec();
    let mut pg = Pgrp::new();
    pg.bind(dir(DEV_CONS, 0), &dev, MBEFORE).unwrap();
    pg.bind(dir(DEV_PIPE, 0), &dev, MAFTER).unwrap();
    lend(&pg, b"/usr/glenda");
    true
}

fn hook_set_pri(pid: u64, pri: u32) -> port::Result<()> {
    let mut t = PROCS.lock().unwrap();
    let Some(p) = t.iter_mut().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    p.pri = pri;
    Ok(())
}

fn hook_set_private(pid: u64) -> port::Result<()> {
    // The 15-03 "private" verb: recorded-only this era (no /proc mem
    // files to exclude yet) — the test hook accepts for the live pid.
    let t = PROCS.lock().unwrap();
    if t.iter().any(|p| p.pid == pid) {
        Ok(())
    } else {
        Err("devproc: no such process")
    }
}

fn hook_post(pid: u64, msg: &[u8]) -> port::Result<()> {
    NOTES.lock().unwrap().push((pid, msg.to_vec()));
    Ok(())
}

// The last pid a `waitstop` write asked for (plan 09-13): the arch side's
// hook blocks until that process exits; the fake records and returns.  A
// thread-local `Cell`, so the write it records costs no heap traffic.
thread_local! {
    static WAITED_ON: Cell<u64> = const { Cell::new(0) };
}

fn hook_wait_stop(pid: u64) -> port::Result<()> {
    WAITED_ON.with(|waited| waited.set(pid));
    Ok(())
}

/// Parse a directory read's stat(5) wire records into (name, qid path,
/// mode) triples (libc dirread's dirpackage shape: records are
/// self-delimiting via the size prefix — m = 2 + GBIT16(buf)).
/// Wire layout (dat.rs StatWriter): size[2] type[2] dev[4]
/// qid.typ[1] qid.vers[4] qid.path[8] mode[4] atime[4] mtime[4]
/// length[8] then FOUR length-prefixed strings (name, uid, gid, muid —
/// statcheck walks FOUR; a three-string record fails dirreadall with
/// "empty directory" — the 05-09 gate's catch, pinned here).
fn parse_dir(buf: &[u8]) -> Vec<(String, u64, u32)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 2 <= buf.len() {
        let sz = u16::from_le_bytes([buf[i], buf[i + 1]]) as usize;
        if sz == 0 {
            break;
        }
        let rec = &buf[i..i + 2 + sz];
        let qid_path = u64::from_le_bytes(rec[13..21].try_into().unwrap());
        let mode = u32::from_le_bytes(rec[21..25].try_into().unwrap());
        // Walk the four strings; the record must END exactly after them
        // (statcheck's `buf != ebuf` rejection).
        let mut p = 41usize;
        let mut names = Vec::new();
        for _ in 0..4 {
            let nlen = u16::from_le_bytes([rec[p], rec[p + 1]]) as usize;
            p += 2;
            names.push(String::from_utf8(rec[p..p + nlen].to_vec()).unwrap());
            p += nlen;
        }
        assert_eq!(p, 2 + sz, "the record ends exactly after FOUR strings (statcheck)");
        out.push((names[0].clone(), qid_path, mode));
        i += 2 + sz;
    }
    out
}

/// The whole 05-09 surface (one test — the hooks are set-once).  Order
/// matters: the ctl arm re-reads status to see the recorded priority.
#[test]
fn devproc_root_status_args_ctl_and_note_surface() {
    // Seed the fake table + register the hooks (set-once — one test).
    PROCS.lock().unwrap().extend([
        FakeProc { pid: 1, name: "init", state: "Blocked", argv: b"init\0".to_vec(), pri: 0 },
        FakeProc { pid: 2, name: "rc", state: "Running", argv: b"rc\0-i\0".to_vec(), pri: 0 },
        FakeProc {
            pid: 3,
            name: "paqfs",
            state: "Blocked",
            argv: b"paqfs\0-iv\0/dev/rootfs\0".to_vec(),
            pri: 0,
        },
        // Never exec'd (a fork child pre-exec): args must read EMPTY.
        FakeProc { pid: 4, name: "fork", state: "Ready", argv: Vec::new(), pri: 0 },
    ]);
    devproc::set_proc_hooks(ProcHooks {
        list: hook_list,
        info: hook_info,
        set_pri: hook_set_pri,
        set_private: hook_set_private,
        waitstop: hook_wait_stop,
        kill: hook_kill,
        ns: hook_ns,
    });
    devproc::set_post_hook(hook_post);

    // -- Root dir read: one stat(5) entry per live pid, named by the
    //    decimal pid (ps's dirreadall of open(".") after chdir /proc).
    let root = devproc::attach();
    let mut root_rd = devproc::open(&root, OREAD).expect("the root dir opens OREAD");
    let mut buf = [0u8; 4096];
    let n = devproc::read(&mut root_rd, &mut buf, u64::MAX).expect("the root listing reads");
    let entries = parse_dir(&buf[..n as usize]);
    let names: Vec<&str> = entries.iter().map(|e| e.0.as_str()).collect();
    assert_eq!(names, ["1", "2", "3", "4"], "one entry per live pid, decimal-named");
    for (name, path, mode) in &entries {
        assert!(mode & 0x8000_0000 != 0, "a pid entry is a directory (DMDIR)");
        assert_eq!(*path, name.parse::<u64>().unwrap() * 16, "the dir qid encoding (pid*16)");
    }
    // EOF: a second read at the advanced streaming offset returns 0
    // (dirreadall's loop terminator).
    let n = devproc::read(&mut root_rd, &mut buf, u64::MAX).expect("root EOF read");
    assert_eq!(n, 0, "the listing ends at EOF");

    // -- A pid dir lists its files (the plan's args/ctl/note/status).
    let d = devproc::walk(&root, b"2").expect("walk pid 2");
    let mut d = devproc::open(&d, OREAD).expect("the pid dir opens OREAD");
    let n = devproc::read(&mut d, &mut buf, u64::MAX).expect("the pid dir reads");
    let names: Vec<String> = parse_dir(&buf[..n as usize]).into_iter().map(|e| e.0).collect();
    assert_eq!(names, ["args", "ctl", "note", "notepg", "ns", "status"], "the pid dir's file set");

    // -- status: ≥12 whitespace-separated fields in devproc.c's order
    //    (ps.c's tokenizer map: [0] name, [1] user, [2] state,
    //    [3..=8] six times, [9] memory, [10] basepri, [11] pri).
    let s = devproc::walk(&d, b"status").expect("walk status");
    let mut s = devproc::open(&s, OREAD).expect("status opens OREAD");
    let n = devproc::read(&mut s, &mut buf, u64::MAX).expect("status reads");
    let text = std::str::from_utf8(&buf[..n as usize]).unwrap();
    let fields: Vec<&str> = text.split_whitespace().collect();
    assert!(fields.len() >= 12, "ps tokenizes ≥12 fields (got {})", fields.len());
    assert_eq!(fields[0], "rc", "field 0 is the proc name");
    assert_eq!(fields[1], "glenda", "field 1 is the user (D-02's sane default)");
    assert_eq!(fields[2], "Running", "field 2 is the state");
    for f in &fields[3..12] {
        assert!(f.parse::<u64>().is_ok(), "numeric field: {f}");
    }

    // -- args: the exact argv recorded at exec (NUL-joined on the proc,
    //    space-joined at the read — the donor procargs shape); a
    //    never-exec'd pid reads EMPTY (ps.c:135's Noargs arm).
    let a = devproc::walk(&d, b"args").expect("walk args");
    let mut a = devproc::open(&a, OREAD).expect("args opens OREAD");
    let n = devproc::read(&mut a, &mut buf, u64::MAX).expect("args reads");
    assert_eq!(&buf[..n as usize], b"rc -i", "the exact argv recorded at exec");
    let d4 = devproc::walk(&root, b"4").expect("walk pid 4");
    let a4 = devproc::walk(&d4, b"args").expect("walk pid 4 args");
    let mut a4 = devproc::open(&a4, OREAD).expect("open pid 4 args");
    let n = devproc::read(&mut a4, &mut buf, u64::MAX).expect("never-exec'd args read");
    assert_eq!(n, 0, "a never-exec'd pid's args are EMPTY, not garbage");

    // -- ctl: "pri N" parses + RECORDS (init.c:52's write); the status
    //    read then reports it; unknown verbs error loudly.
    let c = devproc::walk(&d, b"ctl").expect("walk ctl");
    let mut c = devproc::open(&c, OWRITE).expect("ctl opens OWRITE");
    let n = devproc::write(&mut c, b"pri 10").expect("the pri write is accepted");
    assert_eq!(n, 6, "the write takes the message's bytes");
    assert_eq!(
        PROCS.lock().unwrap().iter().find(|p| p.pid == 2).unwrap().pri,
        10,
        "the priority is RECORDED on the proc"
    );
    let mut s2 = devproc::open(&devproc::walk(&d, b"status").unwrap(), OREAD).unwrap();
    let n = devproc::read(&mut s2, &mut buf, u64::MAX).expect("status re-reads");
    let text = std::str::from_utf8(&buf[..n as usize]).unwrap();
    let fields: Vec<&str> = text.split_whitespace().collect();
    assert_eq!(fields[10], "10", "basepri reports the recorded value");
    assert_eq!(fields[11], "10", "pri reports the recorded value");
    let err = devproc::write(&mut c, b"frob 1").expect_err("an unknown ctl verb errors loudly");
    assert!(err.contains("ctl"), "the error names the ctl path: {err}");

    // -- waitstop (plan 09-13, the donor's CMwaitstop): a verb of one word,
    //    taken to the arch side for the ADDRESSED pid, and the dispatch
    //    costs no heap traffic on this side (the wait itself is the arch
    //    side's); a word after it is the malformed write every verb's is.
    let before = allocations();
    let n = devproc::write(&mut c, b"waitstop").expect("the waitstop write reaches the arch side");
    assert_eq!(allocations() - before, 0, "the verb's dispatch allocates nothing");
    assert_eq!(n, 8, "the write takes the verb's bytes");
    assert_eq!(WAITED_ON.with(Cell::get), 2, "for the ADDRESSED pid");
    assert_eq!(
        devproc::write(&mut c, b"waitstop now"),
        Err("devproc: malformed ctl write"),
        "the verb takes nothing after it"
    );

    // -- kill (the donor's CMkill): one word, for the ADDRESSED pid.
    assert_eq!(devproc::write(&mut c, b"kill").expect("the kill write"), 4);
    assert_eq!(KILLED.lock().unwrap().as_slice(), &[2]);
    assert_eq!(devproc::write(&mut c, b"kill 9"), Err("devproc: malformed ctl write"));

    // -- status's user is the process's own.
    let d3 = devproc::walk(&root, b"3").unwrap();
    let mut s3 = devproc::open(&devproc::walk(&d3, b"status").unwrap(), OREAD).unwrap();
    let n = devproc::read(&mut s3, &mut buf, u64::MAX).unwrap();
    let text = std::str::from_utf8(&buf[..n as usize]).unwrap();
    assert_eq!(text.split_whitespace().nth(1), Some("ada"), "field 1 is p->user: {text}");

    // -- ns: the mount table in the donor's lines, then cd; read-only.
    let ns = devproc::walk(&d, b"ns").expect("walk ns");
    assert!(devproc::open(&ns, OWRITE).is_err(), "ns opens OREAD only");
    let mut ns = devproc::open(&ns, OREAD).expect("ns opens OREAD");
    let n = devproc::read(&mut ns, &mut buf, 0).expect("ns reads");
    assert_eq!(
        std::str::from_utf8(&buf[..n as usize]).unwrap(),
        "bind  /dev /dev\nbind -b #c /dev\nbind -a #| /dev\ncd /usr/glenda\n"
    );
    let ns4 = devproc::walk(&d4, b"ns").unwrap();
    let mut ns4 = devproc::open(&ns4, OREAD).unwrap();
    assert!(devproc::read(&mut ns4, &mut buf, 0).is_err(), "no table, no such process");

    // -- note: the 04-08 path is byte-identical (Pitfall 5) — a write
    //    posts the message to the addressed pid via the post hook.
    let nn = devproc::walk(&d, b"note").expect("walk note");
    let mut nn = devproc::open(&nn, OWRITE).expect("note opens OWRITE");
    let n = devproc::write(&mut nn, b"interrupt").expect("the note write posts");
    assert_eq!(n, 9);
    assert_eq!(
        NOTES.lock().unwrap().as_slice(),
        &[(2u64, b"interrupt".to_vec())],
        "the note posts to the ADDRESSED pid (T-04-17)"
    );

    // -- What a status or args file serves is the whole, read at any offset in
    //    any buffer size, and nothing past the end; a pid that is not there is
    //    the loud error at stat and at read.  (The contract the reads must
    //    keep while they stop building their content.)
    let mut piece = [0u8; 64];
    for (file, whole) in [
        (b"status".as_slice(), "rc glenda Running 0 0 0 0 0 0 0 10 10\n"),
        (b"args".as_slice(), "rc -i"),
    ] {
        let mut at = |off: u64, len: usize| -> Vec<u8> {
            let mut o = devproc::open(&devproc::walk(&d, file).unwrap(), OREAD).unwrap();
            let n = devproc::read(&mut o, &mut piece[..len], off).unwrap() as usize;
            piece[..n].to_vec()
        };
        // In pieces of varying sizes from every offset reached: each piece
        // is the whole's tail, as far as the buffer takes it.
        let mut glued = Vec::new();
        let mut off = 0usize;
        for len in [1usize, 2, 5, 13, 64].into_iter().cycle() {
            let got = at(off as u64, len);
            if got.is_empty() {
                break;
            }
            assert!(got.len() <= len, "no more than the buffer takes");
            assert_eq!(
                got.as_slice(),
                &whole.as_bytes()[off..off + got.len()],
                "{file:?} from {off}"
            );
            glued.extend_from_slice(&got);
            off += got.len();
        }
        assert_eq!(glued, whole.as_bytes(), "{file:?}: read in pieces, it is the whole");
        assert!(at(off as u64 + 1, 64).is_empty(), "past the end is EOF");
        assert!(at(1 << 40, 64).is_empty(), "and far past it");
        // The streaming offset (u64::MAX) advances by what each read served.
        let mut o = devproc::open(&devproc::walk(&d, file).unwrap(), OREAD).unwrap();
        let mut streamed = Vec::new();
        loop {
            let n = devproc::read(&mut o, &mut piece[..3], u64::MAX).unwrap() as usize;
            if n == 0 {
                break;
            }
            streamed.extend_from_slice(&piece[..n]);
        }
        assert_eq!(streamed, whole.as_bytes(), "{file:?}: streamed, it is the whole");
    }
    let gone = devproc::walk(&root, b"99").expect("walk a pid that is not there");
    let gone = devproc::walk(&gone, b"status").unwrap();
    let mut sb = [0u8; 256];
    assert!(devproc::stat(&gone, &mut sb).is_err(), "the stat of a missing pid's status errors");
    let mut gone = devproc::open(&gone, OREAD).unwrap();
    let mut served = [0u8; 256];
    assert!(devproc::read(&mut gone, &mut served, 0).is_err(), "its read errors");

    // -- A `ps` line costs no heap traffic: the arch side lends the name and
    //    the arguments, and the stat and the read copy them into the caller's
    //    buffer (until 2026-12-06 a stat cloned both and built the line to
    //    take its length, and a read built it again).
    for (file, what) in [(b"status".as_slice(), "status"), (b"args".as_slice(), "args")] {
        let c = devproc::walk(&d, file).expect("walk the file");
        let before = allocations();
        devproc::stat(&c, &mut sb).expect("the file stats");
        assert_eq!(allocations() - before, 0, "a {what} file's stat allocates nothing");
        let mut o = devproc::open(&c, OREAD).expect("the file opens");
        let before = allocations();
        let n = devproc::read(&mut o, &mut served, u64::MAX).expect("the file reads");
        assert_eq!(allocations() - before, 0, "a {what} file's read allocates nothing");
        // The stat record's length field (StatWriter's order: 33 bytes in).
        let length = u64::from_le_bytes(sb[33..41].try_into().unwrap());
        assert_eq!(n, length, "the stat's length is what the read serves");
    }
}
