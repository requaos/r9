//! devproc — the per-process device.  The tree:
//! /proc (the root, a directory) → /proc/<pid>/ (a directory per live
//! pid) → the per-pid files note, status, args, ctl, and (when the arch
//! side registers migration hooks) the read-only binary dirty and snap.
//!
//! The note path: /proc/<pid>/note writes append
//! the message bytes (bounded to ERRMAX with a NUL-terminated copy) to
//! the addressed process's note queue via the injected post hook — the
//! write resolves the addressed pid and no other target (no
//! broadcast, no group semantics).  libc's `postnote(PNPROC, pid, msg)`
//! works unmodified (there is no postnote syscall — the note arrives by
//! a device write); delivery occurs on return to user mode.
//!
//! /proc/<pid>/notepg is the group path (the donor's Qnotepg): its open
//! latches the addressed process's note group, and each write posts the
//! note to every live user process in that group except the writer
//! (pgrp.c's pgrpnote), so libc's `postnote(PNGROUP, pid, msg)` works too.
//!
//! The ps(1) contract: ps does
//! `chdir("/proc")`, `open(".")`, and dirreadall — a DIRECTORY read of
//! the root carrying one stat(5) wire entry per live pid, each named by
//! its decimal pid (sys/src/cmd/ps.c:33-45) — then reads
//! `<pid>/status` and `<pid>/args` per entry:
//!   * status emits ≥12 whitespace-separated fields in devproc.c's
//!     order (ps.c:80-87's tokenizer map: [0] name, [1] user, [2]
//!     state, [3..=8] six time fields, [9] memory, [10] basepri,
//!     [11] pri).  The field COUNT and order are the contract ps
//!     parses; r9 has no analog for the time/memory fields this era,
//!     so they are zero-filled, while name/state
//!     are real and basepri/pri report the recorded ctl value.
//!   * args serves the argv the kernel recorded AT EXEC (proc.rs's
//!     Proc.argv — truthful, never reconstructed from user memory at
//!     read time), space-joined per the donor's procargs
//!     (the %q quoting is a no-measured-caller era limit).  A pid that
//!     never exec'd reads EMPTY (ps prints just the name — ps.c:135's
//!     Noargs arm), never garbage.
//!   * ctl records `pri N` and `fixedpri N` through the architecture hooks,
//!     and `kill` ends the process with `sys: killed`.
//!   * ns serves the mount table as the donor's `bind`/`mount` lines and a
//!     closing `cd` (devproc.c's Qns, mntscan order).
//!
//! The proc-table bookkeeping lives in the arch crate, so the data
//! crosses via injected hooks — the same dependency inversion as the
//! note-post hook (and devcons's `Console::set_uart`): the arch
//! side registers a ProcHooks set once at boot, and the reads/writes
//! call it.  The info hook LENDS: it hands a pid's name and arguments
//! to a callback for the call's duration (the arch side holds its table
//! meanwhile), and the status and args files are served part by part
//! into the caller's buffer — a stat counts the parts, a read copies
//! them without allocating a complete line.
//!
//! Qid encoding: the
//! root is path 0; a pid's directory is `pid*16`; its files are
//! `pid*16 + slot` with note = 1, status = 2, args = 3, ctl = 4,
//! dirty = 5, snap = 6, notepg = 7, ns = 8.  Pids
//! start at 1 and slots are < 16, so the kinds never collide (path/16 is
//! the pid, path%16 the kind).  qid.vers carries the pid, as the donor's
//! PID(q) does; the path encoding stays an internal choice.

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, DEV_PROC, OMASK, OREAD, OWRITE, Qid};
use crate::mcslock::{Lock, LockNode};
use crate::proc_mig;
use crate::ras::{OpenFormat, is_obinary_mode};

/// Plan 9 Qid type bytes (sys/include/libc.h).
const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

/// The per-pid file slots (the module header's qid encoding).
const SLOT_NOTE: u64 = 1;
const SLOT_STATUS: u64 = 2;
const SLOT_ARGS: u64 = 3;
const SLOT_CTL: u64 = 4;
const SLOT_DIRTY: u64 = 5;
const SLOT_SNAP: u64 = 6;
const SLOT_NOTEPG: u64 = 7;
const SLOT_NS: u64 = 8;
pub const SLOT_MEM: u64 = 9;
pub const SLOT_AEAD_STAGE: u64 = 10;
pub const SLOT_SEGMENTS: u64 = 11;
/// Slots per pid: the qid path is `pid * SLOTS + slot`.
const SLOTS: u64 = 16;

/// Root `/proc/migclone` qid path; opened chans carry `OPEN_BASE + pid`.
pub const MIGCLONE_QID_PATH: u64 = 1;
pub const MIGCLONE_OPEN_BASE: u64 = 1u64 << 60;

/// The stat(5) wire's name for the root (the donor's procgen DEVDOTDOT
/// name, "#p").
const ROOT_NAME: &[u8] = b"#p";

/// The donor's ERRMAX (lib.h): a note message is bounded n < ERRMAX-1 at
/// the write.
const ERRMAX: usize = 128;

/// The donor's PriNormal (portdat.h): a priority above it is the
/// hostowner's to set (procctlreq's CMpri/CMfixedpri gate).
const PRI_NORMAL: u32 = 10;

/// `iseve()` without the hook-registration error: host tests that never
/// install the user hooks keep the single-user default (the caller is
/// not eve); the kernel always has them.
fn is_eve() -> bool {
    crate::devcons::iseve().unwrap_or(false)
}

/// The pid-dir listing's file table (name, slot, mode) — alphabetical,
/// the donor devproc.c dirtab's ordering style.  ctl and note take the
/// donor's default `p->procmode` (0640, proc.c); status is 0444.  args is
/// read-only (0444) because there is no setargs operation. dirty/snap are binary
/// files and are listed only when `ProcMigHooks` is registered.
const PID_FILES: [(&[u8], u64, u32); 11] = [
    (b"aead_stage", SLOT_AEAD_STAGE, 0o200),
    (b"args", SLOT_ARGS, 0o444),
    (b"ctl", SLOT_CTL, 0o640),
    (b"dirty", SLOT_DIRTY, 0o400),
    (b"mem", SLOT_MEM, 0o600),
    (b"note", SLOT_NOTE, 0o640),
    (b"notepg", SLOT_NOTEPG, 0o640),
    (b"ns", SLOT_NS, 0o444),
    (b"segments", SLOT_SEGMENTS, 0o600),
    (b"snap", SLOT_SNAP, 0o600),
    (b"status", SLOT_STATUS, 0o444),
];

/// Whether `slot` is one of the migration files hidden when no arch
/// backend registered `ProcMigHooks`.
fn is_mig_slot(slot: u64) -> bool {
    matches!(slot, SLOT_DIRTY | SLOT_SNAP | SLOT_MEM | SLOT_AEAD_STAGE | SLOT_SEGMENTS)
}

/// The arch-side note-post hook signature: validate the pid,
/// append to that process's note queue.
type PostHook = fn(u64, &[u8]) -> Result<()>;

/// The arch-side note-post hook.  Registered once (single writer, pre-EL0;
/// read from syscall context thereafter) — the mcslock idiom guards the
/// one-time publish, mirroring devroot's ROOT_IMG.
static POST_HOOK: Lock<Option<PostHook>> = Lock::new("devproc", None);

/// Register the arch-side note-post hook.  Called once during boot before
/// any user process exists; a second registration is a boot bug.
pub fn set_post_hook(hook: PostHook) {
    let node = LockNode::new();
    let mut guard = POST_HOOK.lock(&node);
    assert!(guard.is_none(), "devproc: post hook registered twice");
    *guard = Some(hook);
}

/// The arch-side note-group hooks behind /proc/<pid>/notepg: `noteid`
/// answers a live pid's note group (the open's latch), `post` delivers a
/// note to every live user process of a group but the caller (pgrpnote:
/// Moribund and kernel processes are skipped, per-process failures
/// ignored), and `current` is the caller's pid (the donor's nonone test).
#[derive(Clone, Copy)]
pub struct NoteGroupHooks {
    pub noteid: fn(u64) -> Result<u64>,
    pub post: fn(u64, &[u8]),
    pub current: fn() -> u64,
}

static NOTE_GROUP_HOOKS: Lock<Option<NoteGroupHooks>> = Lock::new("devproc-notepg", None);

/// Register the arch-side note-group hooks, once, before the first exec.
pub fn set_note_group_hooks(hooks: NoteGroupHooks) {
    let node = LockNode::new();
    let mut guard = NOTE_GROUP_HOOKS.lock(&node);
    assert!(guard.is_none(), "devproc: note group hooks registered twice");
    *guard = Some(hooks);
}

fn note_group_hooks() -> Result<NoteGroupHooks> {
    let node = LockNode::new();
    (*NOTE_GROUP_HOOKS.lock(&node)).ok_or("devproc: note group hooks not registered")
}

/// The calling process's note group, when the arch hooks are installed.
#[cfg_attr(any(test, feature = "test-support"), allow(dead_code))]
pub(crate) fn current_noteid() -> Option<u64> {
    let hooks = {
        let node = LockNode::new();
        (*NOTE_GROUP_HOOKS.lock(&node))?
    };
    (hooks.noteid)((hooks.current)()).ok()
}

/// The donor's `nonone`: user `none` may touch only its own process,
/// unless it is the hostowner.  Host tests without user hooks are not none.
fn nonone(hooks: &NoteGroupHooks, pid: u64) -> Result<()> {
    if pid == (hooks.current)() {
        return Ok(());
    }
    let none = crate::devcons::current_user().is_ok_and(|u| u == b"none");
    if none && !is_eve() { Err("devproc: permission denied") } else { Ok(()) }
}

/// The per-pid status/args data the arch side LENDS for one call: the
/// proc name (the whole name the arch side keeps), the donor-statename
/// state string, the exec-recorded argv (NUL-joined; empty for a
/// never-exec'd proc), and the recorded ctl priority.  The slices are
/// the arch side's own, good only inside the call that lends them —
/// its table is held meanwhile — so what is served copies them out and
/// clones nothing.
pub struct ProcInfo<'a> {
    pub name: &'a [u8],
    /// The process's owner (`p->user`), status's second field.
    pub user: &'a [u8],
    pub state: &'static str,
    pub args: &'a [u8],
    pub pri: u32,
}

/// The arch side's info hook: lends a pid's `ProcInfo` to the callback
/// and answers whether the pid is live.  The callback must take a
/// `ProcInfo` of any lifetime, since the arch side chooses it.
pub type ProcInfoHook = for<'a> fn(u64, &'a mut (dyn for<'i> FnMut(ProcInfo<'i>) + 'a)) -> bool;

/// The arch side's namespace hook: lends a pid's mount table and the name
/// of its dot to the callback (`#p/N/ns`); false for no such live process.
pub type NsHook = for<'a> fn(u64, &'a mut (dyn FnMut(&crate::pgrp::Pgrp, &[u8]) + 'a)) -> bool;

/// The arch-side proc-table hooks (the note-post hook's
/// siblings): `list` returns the LIVE (non-Moribund) pids (the root
/// listing's content); `info` lends a pid's status/args data and
/// answers false for no such live process; `set_pri` records a ctl
/// priority write; `set_private` records the donor's privatemem flag.
#[derive(Clone, Copy)]
pub struct ProcHooks {
    pub list: fn() -> alloc::vec::Vec<u64>,
    pub info: ProcInfoHook,
    pub set_pri: fn(u64, u32) -> Result<()>,
    /// Record the "private" ctl verb on the addressed pid (the donor's
    /// p->privatemem = 1; the /proc mem exclusions ride the donor's
    /// arms when /proc mem files land).
    pub set_private: fn(u64) -> Result<()>,
    /// `waitstop` on the addressed pid (the donor's `procstopwait`): the
    /// call returns when that process has exited, and answers an error to
    /// a second waiter. It blocks in the writing process's syscall.
    pub waitstop: fn(u64) -> Result<()>,
    /// The `kill` ctl verb (the donor's CMkill): the process exits with
    /// `sys: killed` at its next return to user mode, handler or not.
    pub kill: fn(u64) -> Result<()>,
    /// `#p/N/ns`'s mount table.
    pub ns: NsHook,
}

/// The arch-side proc hooks.  Same one-time-publish idiom as POST_HOOK.
static PROC_HOOKS: Lock<Option<ProcHooks>> = Lock::new("devproc-hooks", None);

/// Register the arch-side proc-table hooks.  Called once during boot
/// before any user process exists; a second registration is a boot bug.
pub fn set_proc_hooks(hooks: ProcHooks) {
    let node = LockNode::new();
    let mut guard = PROC_HOOKS.lock(&node);
    assert!(guard.is_none(), "devproc: proc hooks registered twice");
    *guard = Some(hooks);
}

/// The registered hooks, or the loud not-registered error (a pre-exec
/// read/write is a boot-orchestration bug — the hooks land before the
/// first exec).
fn proc_hooks() -> Result<ProcHooks> {
    let node = LockNode::new();
    (*PROC_HOOKS.lock(&node)).ok_or("devproc: proc hooks not registered")
}

/// Lend `pid`'s status/args data to `lend` (the arch side's `info`
/// hook).  The slices die with the call.  A missing or dead pid is the
/// loud "no such process" (the donor's Eprocdied shape).
fn with_info(pid: u64, lend: &mut dyn FnMut(ProcInfo<'_>)) -> Result<()> {
    let hooks = proc_hooks()?;
    if (hooks.info)(pid, lend) { Ok(()) } else { Err("devproc: no such process") }
}

pub(crate) fn revoke(sel: &crate::principal::Selector) -> Result<()> {
    crate::principal::revoke(sel, proc_hooks()?.kill)
}

/// The Qid path encoding (the module header's scheme): the root is 0; a
/// pid's directory is `pid*16`; a pid's file is `pid*16 + slot`.  The
/// donor stamps qid.vers with the pid (`PID(q)`/`procgen`'s coherence
/// check), so a reused slot's chan is refused at the device.
fn dir_qid(pid: u64) -> Qid {
    Qid { path: pid * SLOTS, vers: pid as u32, typ: QTDIR }
}
fn file_qid(pid: u64, slot: u64) -> Qid {
    Qid { path: pid * SLOTS + slot, vers: pid as u32, typ: QTFILE }
}

/// `v` in decimal ASCII, written from the end of `buf` (a u64 is at most
/// twenty digits); the digits written — the listing's entry names, the
/// pid dir's stat name and the status line's two priorities, none of
/// which touches the heap.
fn dec_into(buf: &mut [u8; 20], mut v: u64) -> &[u8] {
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            return &buf[i..];
        }
    }
}

/// attach: the `/proc` root chan (r9 serves one proc tree this era, so the
/// attach spec is empty — the same shape as devroot's attach_root).
pub fn attach() -> Chan {
    Chan::new(DEV_PROC, Qid { path: 0, vers: 0, typ: QTDIR }, 0)
}

/// Walk a single name component from `c`.  Under the root the component
/// must be all ASCII digits (a pid); under a pid directory the component
/// must be one of the PID_FILES names (note/status/args/ctl).  Anything
/// else is a loud walk error — the tree has no other names.  Pid
/// EXISTENCE is checked at read/write time (the walk is the syntactic
/// half; the data ops are the semantic half).
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("devproc: walk of a non-directory");
    }
    if name.is_empty() || name.contains(&b'/') {
        return Err("devproc: walk takes a single name component");
    }
    if c.qid.path == 0 {
        if name == b"migclone" {
            let mut nc =
                Chan::new(DEV_PROC, Qid { path: MIGCLONE_QID_PATH, vers: 0, typ: QTFILE }, 0);
            nc.path = c.path.clone();
            nc.path.push(b'/');
            nc.path.extend_from_slice(name);
            return Ok(nc);
        }
        // Root → per-process directory: the component must parse as a pid.
        if !name.iter().all(|b| b.is_ascii_digit()) {
            return Err("devproc: not a numeric process name");
        }
        let mut pid: u64 = 0;
        for &b in name {
            pid = pid
                .checked_mul(10)
                .and_then(|p| p.checked_add(u64::from(b - b'0')))
                .ok_or("devproc: process name overflows")?;
        }
        if pid == 0 {
            return Err("devproc: not a numeric process name");
        }
        if pid > (u64::MAX - (SLOTS - 1)) / SLOTS {
            return Err("devproc: process name overflows");
        }
        let mut nc = Chan::new(DEV_PROC, dir_qid(pid), 0);
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    } else {
        // Pid directory → one of the per-pid files, and nothing else.
        let Some((_, slot, _)) = PID_FILES.iter().find(|(n, _, _)| *n == name) else {
            return Err("devproc: unknown per-process name");
        };
        let pid = c.qid.path / SLOTS;
        let mut nc = Chan::new(DEV_PROC, file_qid(pid, *slot), 0);
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    }
}

/// Open `c`: the directories open OREAD (ps's `open(".")` + a pid dir's
/// listing); status/args open OREAD; note/ctl/notepg open OWRITE (the
/// note discipline, extended to ctl).  Every other mode errors loudly —
/// the scope guard is the open path.  A notepg open latches the target's
/// note group on the chan, so later writes reach the group even after
/// the process itself has gone (the donor's `c->pgrpid.vers`).
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let access = mode & OMASK;
    let format = OpenFormat::from_open_mode(mode);
    if c.qid.path == MIGCLONE_QID_PATH {
        if access != OREAD || format.is_binary() {
            return Err("devproc: migclone opens OREAD only");
        }
        let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
        let target = hooks.create_mig_container()?;
        let path =
            MIGCLONE_OPEN_BASE.checked_add(target).ok_or("devproc: migclone pid overflow")?;
        let mut nc = Chan::new(c.dev, Qid { path, vers: 0, typ: QTFILE }, access);
        nc.path = c.path.clone();
        return Ok(nc);
    }
    let mut noteid = 0;
    if c.qid.typ == QTDIR {
        if access != OREAD || format.is_binary() {
            return Err("devproc: directories open OREAD only");
        }
    } else {
        let slot = c.qid.path % SLOTS;
        let ok = match slot {
            SLOT_STATUS | SLOT_ARGS | SLOT_DIRTY | SLOT_NS => access == OREAD,
            SLOT_NOTE | SLOT_CTL | SLOT_NOTEPG | SLOT_AEAD_STAGE => access == OWRITE,
            SLOT_SNAP | SLOT_MEM | SLOT_SEGMENTS => matches!(access, OREAD | OWRITE),
            _ => false,
        };
        if !ok {
            return Err("devproc: bad per-process file mode");
        }
        if format.is_binary() && slot != SLOT_STATUS {
            return Err("devproc: binary format is only supported for status");
        }
        if slot == SLOT_NOTEPG {
            let pid = c.qid.path / SLOTS;
            let hooks = note_group_hooks()?;
            nonone(&hooks, pid)?;
            noteid = (hooks.noteid)(pid)?;
        }
    }
    let stored_mode = if c.qid.typ != QTDIR && c.qid.path % SLOTS == SLOT_STATUS {
        format.apply_open_mode(access)
    } else {
        access
    };
    let mut nc = Chan::new(c.dev, c.qid, stored_mode);
    nc.path = c.path.clone();
    nc.noteid = noteid;
    Ok(nc)
}

/// stat of a devproc chan (the namec stat dispatch's
/// devproc leg; the wire shape is the shared StatWriter).  Directories
/// stat with DMDIR|0555; the per-pid files stat by slot (note/ctl 0666,
/// status/args 0444) with the status/args lengths computed from the
/// live data (they vary with the name/argv).
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    if c.qid.path == 0 {
        return write_stat_record(sb, ROOT_NAME, c.qid, 0x8000_0000 | 0o555, 0);
    }
    if c.qid.path == MIGCLONE_QID_PATH || c.qid.path >= MIGCLONE_OPEN_BASE {
        let length = if c.qid.path >= MIGCLONE_OPEN_BASE {
            let pid = c.qid.path - MIGCLONE_OPEN_BASE;
            let mut nbuf = [0u8; 20];
            dec_into(&mut nbuf, pid).len() as u64 + 1
        } else {
            0
        };
        return write_stat_record(sb, b"migclone", c.qid, 0o600, length);
    }
    if c.qid.typ == QTDIR {
        // The per-pid directory's name is the pid (decimal).
        let pid = c.qid.path / SLOTS;
        let mut nbuf = [0u8; 20];
        return write_stat_record(sb, dec_into(&mut nbuf, pid), c.qid, 0x8000_0000 | 0o555, 0);
    }
    let pid = c.qid.path / SLOTS;
    let slot = c.qid.path % SLOTS;
    let Some((name, _, mode)) = PID_FILES.iter().find(|(_, s, _)| *s == slot) else {
        return Err("devproc: stat of unknown file");
    };
    let length = match slot {
        SLOT_STATUS if is_obinary_mode(c.mode) => PROC_STATUS_BINARY_LEN as u64,
        SLOT_STATUS => Served::Status.length(pid)?,
        SLOT_ARGS => Served::Args.length(pid)?,
        SLOT_DIRTY | SLOT_SNAP | SLOT_MEM | SLOT_AEAD_STAGE | SLOT_SEGMENTS => {
            if !proc_mig::is_supported() {
                return Err(proc_mig::MIG_NOT_SUPPORTED);
            }
            0
        }
        _ => 0,
    };
    write_stat_record(sb, name, c.qid, *mode, length)
}

/// One stat(5) wire record (devcons's shape; uid/gid/muid glenda).
/// FOUR strings — name, uid, gid, muid: libc's dirreadall
/// (ps's directory read) runs statcheck on every record, which walks
/// FOUR length-prefixed strings and rejects a record that ends early
/// (convM2D.c) — a three-string record fails the whole directory read
/// with "empty directory".
fn write_stat_record(
    sb: &mut [u8],
    name: &[u8],
    qid: crate::dat::Qid,
    mode: u32,
    length: u64,
) -> Result<u64> {
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("devproc: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0); // type: unused this era
    w.u32(crate::dat::DEV_PROC as u32);
    w.u8(qid.typ);
    w.u32(qid.vers);
    w.u64(qid.path);
    w.u32(mode);
    w.u32(0); // atime
    w.u32(0); // mtime
    w.u64(length);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda"); // muid — the fourth string statcheck walks
    Ok(w.finish())
}

/// What the status and args files' contents are handed to, part by part:
/// a stat counts them, a read copies them.  Neither assembles the whole,
/// so neither allocates.
trait PartSink {
    fn part(&mut self, part: &[u8]);
}

/// The parts' whole length (a stat's length field).
struct Len(usize);

impl PartSink for Len {
    fn part(&mut self, part: &[u8]) {
        self.0 += part.len();
    }
}

/// The parts copied into `buf` from byte `skip` of the whole, each after
/// the last (the pread convention: nothing at or past the end).
struct At<'a> {
    skip: u64,
    buf: &'a mut [u8],
    filled: usize,
}

impl PartSink for At<'_> {
    fn part(&mut self, part: &[u8]) {
        let skip = self.skip.min(part.len() as u64) as usize;
        self.skip -= skip as u64;
        let rest = &part[skip..];
        let n = rest.len().min(self.buf.len() - self.filled);
        self.buf[self.filled..self.filled + n].copy_from_slice(&rest[..n]);
        self.filled += n;
    }
}

/// Versioned binary `/proc/<pid>/status` record (OBIN-01, P3).
pub const PROC_STATUS_BINARY_MAGIC: [u8; 8] = *b"R9PSTAT1";
/// Supported binary status codec version.
pub const PROC_STATUS_BINARY_VERSION: u16 = 1;
/// Fixed binary status record length.
pub const PROC_STATUS_BINARY_LEN: usize = 256;

const STATUS_HEADER_LEN: usize = 16;
const STATUS_NAME_CAP: usize = 64;
const STATUS_USER_CAP: usize = 32;
const STATUS_STATE_CAP: usize = 32;
const STATUS_NAME_OFF: usize = 40;
const STATUS_USER_OFF: usize = STATUS_NAME_OFF + STATUS_NAME_CAP;
const STATUS_STATE_OFF: usize = STATUS_USER_OFF + STATUS_USER_CAP;

/// Decoded versioned binary `/proc/<pid>/status` record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcStatusBinary {
    /// Process id.
    pub pid: u64,
    /// Process name.
    pub name: Vec<u8>,
    /// Owner.
    pub user: Vec<u8>,
    /// State string.
    pub state: Vec<u8>,
    /// Base priority.
    pub basepri: u32,
    /// Current priority.
    pub pri: u32,
}

fn encode_status_binary(pid: u64, info: &ProcInfo<'_>) -> Result<Vec<u8>> {
    let state = info.state.as_bytes();
    if info.name.len() > STATUS_NAME_CAP
        || info.user.len() > STATUS_USER_CAP
        || state.len() > STATUS_STATE_CAP
    {
        return Err("devproc: binary status field too long");
    }
    let mut out = alloc::vec![0u8; PROC_STATUS_BINARY_LEN];
    out[..8].copy_from_slice(&PROC_STATUS_BINARY_MAGIC);
    out[8..10].copy_from_slice(&PROC_STATUS_BINARY_VERSION.to_le_bytes());
    out[10..12].copy_from_slice(&(STATUS_HEADER_LEN as u16).to_le_bytes());
    out[12..16].copy_from_slice(&(PROC_STATUS_BINARY_LEN as u32).to_le_bytes());
    out[16..24].copy_from_slice(&pid.to_le_bytes());
    out[24..28].copy_from_slice(&info.pri.to_le_bytes());
    out[28..32].copy_from_slice(&info.pri.to_le_bytes());
    out[32..34].copy_from_slice(&(info.name.len() as u16).to_le_bytes());
    out[34..36].copy_from_slice(&(info.user.len() as u16).to_le_bytes());
    out[36..38].copy_from_slice(&(state.len() as u16).to_le_bytes());
    out[STATUS_NAME_OFF..STATUS_NAME_OFF + info.name.len()].copy_from_slice(info.name);
    out[STATUS_USER_OFF..STATUS_USER_OFF + info.user.len()].copy_from_slice(info.user);
    out[STATUS_STATE_OFF..STATUS_STATE_OFF + state.len()].copy_from_slice(state);
    Ok(out)
}

/// Decode and bounds-check a versioned binary `/proc/<pid>/status` record.
pub fn decode_status_binary(blob: &[u8]) -> Result<ProcStatusBinary> {
    if blob.len() != PROC_STATUS_BINARY_LEN {
        return Err("devproc: binary status record has the wrong length");
    }
    if blob[..8] != PROC_STATUS_BINARY_MAGIC {
        return Err("devproc: binary status magic mismatch");
    }
    let version = u16::from_le_bytes([blob[8], blob[9]]);
    if version != PROC_STATUS_BINARY_VERSION {
        return Err("devproc: unsupported binary status version");
    }
    let header_len = u16::from_le_bytes([blob[10], blob[11]]) as usize;
    let record_len = u32::from_le_bytes(blob[12..16].try_into().expect("4")) as usize;
    if header_len != STATUS_HEADER_LEN || record_len != PROC_STATUS_BINARY_LEN {
        return Err("devproc: malformed binary status header lengths");
    }
    let pid = u64::from_le_bytes(blob[16..24].try_into().expect("8"));
    let basepri = u32::from_le_bytes(blob[24..28].try_into().expect("4"));
    let pri = u32::from_le_bytes(blob[28..32].try_into().expect("4"));
    let name_len = u16::from_le_bytes([blob[32], blob[33]]) as usize;
    let user_len = u16::from_le_bytes([blob[34], blob[35]]) as usize;
    let state_len = u16::from_le_bytes([blob[36], blob[37]]) as usize;
    if name_len > STATUS_NAME_CAP || user_len > STATUS_USER_CAP || state_len > STATUS_STATE_CAP {
        return Err("devproc: binary status field length out of bounds");
    }
    Ok(ProcStatusBinary {
        pid,
        name: blob[STATUS_NAME_OFF..STATUS_NAME_OFF + name_len].to_vec(),
        user: blob[STATUS_USER_OFF..STATUS_USER_OFF + user_len].to_vec(),
        state: blob[STATUS_STATE_OFF..STATUS_STATE_OFF + state_len].to_vec(),
        basepri,
        pri,
    })
}

fn status_binary_blob(pid: u64) -> Result<Vec<u8>> {
    let mut result: Option<Result<Vec<u8>>> = None;
    with_info(pid, &mut |info| {
        result = Some(encode_status_binary(pid, &info));
    })?;
    result.unwrap_or(Err("devproc: no such process"))
}

fn read_status_binary(pid: u64, buf: &mut [u8], off: u64) -> Result<u64> {
    if off % PROC_STATUS_BINARY_LEN as u64 != 0 {
        return Err("devproc: binary status offset is not 256-byte aligned");
    }
    if off >= PROC_STATUS_BINARY_LEN as u64 {
        return Ok(0);
    }
    if buf.len() < PROC_STATUS_BINARY_LEN {
        return Err("devproc: binary status read is truncated");
    }
    let blob = status_binary_blob(pid)?;
    buf[..PROC_STATUS_BINARY_LEN].copy_from_slice(&blob);
    Ok(PROC_STATUS_BINARY_LEN as u64)
}

/// The status line's parts in order (the stat's length and the read
/// share them): ≥12 whitespace-separated fields in devproc.c's order —
/// name, user, state, six zero-filled time fields, zero-filled memory
/// (KB), basepri, pri (ps.c's tokenizer contract; the zero-filled fields
/// are the no-analog arms).  The line ends with a newline (whitespace to
/// the tokenizer).
fn status_parts(pid: u64, sink: &mut dyn PartSink) -> Result<()> {
    with_info(pid, &mut |info| {
        sink.part(info.name);
        sink.part(b" ");
        sink.part(info.user);
        sink.part(b" ");
        sink.part(info.state.as_bytes());
        sink.part(b" 0 0 0 0 0 0 0 ");
        let mut nbuf = [0u8; 20];
        sink.part(dec_into(&mut nbuf, u64::from(info.pri)));
        sink.part(b" ");
        sink.part(dec_into(&mut nbuf, u64::from(info.pri)));
        sink.part(b"\n");
    })
}

/// The args file's parts: the exec-recorded argv (NUL-joined on the
/// proc) space-joined — the donor procargs's shape (the %q quoting is a
/// no-measured-caller era limit).  Empty for a never-exec'd pid (ps.c's
/// Noargs arm prints just the name).
fn args_parts(pid: u64, sink: &mut dyn PartSink) -> Result<()> {
    with_info(pid, &mut |info| {
        for (i, arg) in info.args.split(|&b| b == 0).filter(|a| !a.is_empty()).enumerate() {
            if i > 0 {
                sink.part(b" ");
            }
            sink.part(arg);
        }
    })
}

/// The two files whose content is lent at each call, by slot: what a
/// stat reports and what a read serves.
#[derive(Clone, Copy)]
enum Served {
    Status,
    Args,
}

impl Served {
    fn parts(self, pid: u64, sink: &mut dyn PartSink) -> Result<()> {
        match self {
            Self::Status => status_parts(pid, sink),
            Self::Args => args_parts(pid, sink),
        }
    }

    /// The content's length (the stat's length field; the pid dir's
    /// listing).
    fn length(self, pid: u64) -> Result<u64> {
        let mut count = Len(0);
        self.parts(pid, &mut count)?;
        Ok(count.0 as u64)
    }

    /// The content from byte `off` into `buf`, as much as it takes (the
    /// pread convention; EOF = 0 at or past the end).
    fn read_at(self, pid: u64, buf: &mut [u8], off: u64) -> Result<u64> {
        let mut into = At { skip: off, buf, filled: 0 };
        self.parts(pid, &mut into)?;
        Ok(into.filled as u64)
    }
}

/// `#p/N/ns`: the process's mount table in the donor's `bind`/`mount`/`cd`
/// lines, rendered whole at each read (Harvey's one-entry-per-read walk
/// is a byte stream here, so `ns` splits it on newlines).
fn ns_text(pid: u64) -> Result<alloc::vec::Vec<u8>> {
    let hooks = proc_hooks()?;
    let mut text = alloc::vec::Vec::new();
    if (hooks.ns)(pid, &mut |pg, dot| text = pg.ns_text(dot)) {
        Ok(text)
    } else {
        Err("devproc: no such process")
    }
}

/// Serve `content` at `off` into `buf` (the pread convention; EOF = 0 at
/// or past the end) — the dir listings and file contents share it.
fn serve_at(content: &[u8], buf: &mut [u8], off: u64) -> u64 {
    let start = (off as usize).min(content.len());
    let avail = &content[start..];
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    n as u64
}

/// Read from a devproc chan.  The root dir serves one stat(5)
/// wire entry per LIVE pid (named by the decimal pid — ps's dirreadall
/// of `open(".")`); a pid dir serves its PID_FILES listing; status
/// serves the ≥12-field line; args serves the exec-recorded argv; dirty
/// and snap serve the binary migration streams (a fresh harvest
/// per read — the connection-latched snapshot belongs to the EXT_OBINARY
/// open path).  note is write-only and ctl is write-only — reads of either
/// error loudly.  `offset` u64::MAX uses + advances the chan's streaming
/// offset (the pread convention).
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let off = if offset == u64::MAX { c.offset } else { offset };
    let n = if c.qid.path == MIGCLONE_QID_PATH {
        return Err("devproc: migclone not open");
    } else if c.qid.path >= MIGCLONE_OPEN_BASE {
        let target = c.qid.path - MIGCLONE_OPEN_BASE;
        let mut nbuf = [0u8; 20];
        let digits = dec_into(&mut nbuf, target);
        let mut text = [0u8; 21];
        let len = digits.len();
        text[..len].copy_from_slice(digits);
        text[len] = b'\n';
        serve_at(&text[..len + 1], buf, off)
    } else if c.qid.path == 0 {
        // The root listing: one entry per live pid (the list hook),
        // rebuilt per call (the table may change between reads).
        let hooks = proc_hooks()?;
        let mut listing = alloc::vec::Vec::new();
        for pid in (hooks.list)() {
            let start = listing.len();
            let mut nbuf = [0u8; 20];
            let name = dec_into(&mut nbuf, pid);
            listing.resize(start + 41 + (2 + name.len()) + 3 * (2 + 6), 0);
            write_stat_record(&mut listing[start..], name, dir_qid(pid), 0x8000_0000 | 0o555, 0)?;
        }
        if proc_mig::is_supported() {
            let name = b"migclone";
            let start = listing.len();
            listing.resize(start + 41 + (2 + name.len()) + 3 * (2 + 6), 0);
            write_stat_record(
                &mut listing[start..],
                name,
                Qid { path: MIGCLONE_QID_PATH, vers: 0, typ: QTFILE },
                0o600,
                0,
            )?;
        }
        serve_at(&listing, buf, off)
    } else if c.qid.typ == QTDIR {
        // The pid dir's file listing (args/ctl/dirty/note/snap/status;
        // the migration pair appears only when the arch side backs it).
        let pid = c.qid.path / SLOTS;
        let mut listing = alloc::vec::Vec::new();
        for (name, slot, mode) in PID_FILES {
            if is_mig_slot(slot) && !proc_mig::is_supported() {
                continue;
            }
            let length = match slot {
                SLOT_STATUS => Served::Status.length(pid)?,
                SLOT_ARGS => Served::Args.length(pid)?,
                _ => 0,
            };
            let start = listing.len();
            listing.resize(start + 41 + (2 + name.len()) + 3 * (2 + 6), 0);
            write_stat_record(&mut listing[start..], name, file_qid(pid, slot), mode, length)?;
        }
        serve_at(&listing, buf, off)
    } else {
        match c.qid.path % SLOTS {
            SLOT_STATUS if is_obinary_mode(c.mode) => {
                read_status_binary(c.qid.path / SLOTS, buf, off)?
            }
            SLOT_STATUS => Served::Status.read_at(c.qid.path / SLOTS, buf, off)?,
            SLOT_ARGS => Served::Args.read_at(c.qid.path / SLOTS, buf, off)?,
            SLOT_DIRTY => {
                let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                let data = hooks.harvest_dirty_mm(c.qid.path / SLOTS, true)?;
                let blob = proc_mig::encode_proc_dirty(&data)?;
                serve_at(&blob, buf, off)
            }
            SLOT_SNAP => {
                let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                let pid = c.qid.path / SLOTS;
                let identity = crate::principal::for_snapshot(pid)?;
                let data = hooks.capture_proc_snap(pid)?;
                if u64::from(data.pid) != pid {
                    return Err("devproc: wrong snapshot pid");
                }
                let blob = match identity {
                    Some(_) => proc_mig::encode_identified(&data, crate::migration_wire::PSNAP_WIRE_V3, identity)?,
                    None => proc_mig::encode_proc_snap(&data)?,
                };
                if crate::principal::for_snapshot(pid)? != identity {
                    return Err("devproc: snapshot principal changed");
                }
                serve_at(&blob, buf, off)
            }
            SLOT_NS => serve_at(&ns_text(c.qid.path / SLOTS)?, buf, off),
            SLOT_MEM => {
                if off % 4096 != 0 {
                    return Err("devproc: mem offset must be 4096-aligned");
                }
                if buf.is_empty() || !buf.len().is_multiple_of(4096) {
                    return Err("devproc: mem buffer must be a non-zero 4096-multiple");
                }
                let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                hooks.read_proc_mem(c.qid.path / SLOTS, off, buf)? as u64
            }
            SLOT_SEGMENTS => {
                let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                let layout = hooks.read_mig_segments(c.qid.path / SLOTS)?;
                let blob = layout.to_bytes()?;
                serve_at(&blob, buf, off)
            }
            SLOT_AEAD_STAGE => return Err("devproc: aead_stage is write-only"),
            SLOT_NOTE | SLOT_NOTEPG => return Err("devproc: note files are write-only"),
            SLOT_CTL => return Err("devproc: ctl files are write-only"),
            _ => return Err("devproc: read of unknown file"),
        }
    };
    if offset == u64::MAX {
        c.offset += n;
    }
    Ok(n)
}

/// Write `buf` to the chan `c` names (the note path + ctl):
/// decode the pid and file kind from the chan's qid.
///   * note (kind 1): bound the message to ERRMAX (the note buffer's
///     size, NUL-padded) and hand it to the arch-side post hook.
///   * notepg (kind 7): the same bound, then the post to every member of
///     the group the open latched but the writer; the count is the
///     write's whatever the members took (pgrpnote).
///   * ctl (kind 4): parse `pri N` and record it via the arch-side
///     hooks (accepting + storing is the honest degradation — no
///     scheduler priority exists this era), `private` and `noswap` the
///     same way; `waitstop` blocks the writer until the addressed
///     process has exited; `dirtylog on|off`, `freeze` and
///     `thaw` forward to the migration hooks; an unknown
///     verb errors loudly.
///
/// Returns the byte count taken.
pub fn write(c: &mut Chan, buf: &[u8]) -> Result<u64> {
    if c.qid.typ == QTDIR {
        return Err("devproc: write of a directory");
    }
    if c.mode != OWRITE {
        return Err("devproc: per-process file not open for writing");
    }
    if c.qid.path == MIGCLONE_QID_PATH || c.qid.path >= MIGCLONE_OPEN_BASE {
        return Err("devproc: migclone is read-only");
    }
    let pid = c.qid.path / SLOTS;
    match c.qid.path % SLOTS {
        SLOT_NOTE => {
            // The donor's `if(n >= ERRMAX-1) error(Etoobig)`.
            if buf.len() >= ERRMAX - 1 {
                return Err("devproc: note too big");
            }
            let hook = {
                let node = LockNode::new();
                *POST_HOOK.lock(&node)
            };
            let Some(hook) = hook else {
                return Err("devproc: note post hook not registered");
            };
            hook(pid, buf)?;
            Ok(buf.len() as u64)
        }
        SLOT_NOTEPG => {
            if buf.len() >= ERRMAX - 1 {
                return Err("devproc: note too big");
            }
            if c.noteid == 0 {
                return Err("devproc: notepg not open");
            }
            // D-20 #14: the `term` stop word is delivered as the note
            // `term` (no trailing newline) to every member of the group; rc
            // maps it to SIGTERM and a process without a handler exits with
            // it.  Other writes keep their bytes verbatim.
            let message: &[u8] = match buf {
                b"term" | b"term\n" | b"term\r\n" => b"term",
                other => other,
            };
            (note_group_hooks()?.post)(c.noteid, message);
            Ok(buf.len() as u64)
        }
        SLOT_SNAP => {
            if buf.len() > crate::migration_wire::MAX_SNAP_BYTES as usize {
                return Err(proc_mig::ESNAPTOOBIG);
            }
            let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
            let (snap, principal) = proc_mig::decode_proc_snap(buf)?;
            let login_bytes = proc_mig::snapshot_login(buf)?;
            hooks.restore_proc_snap(pid, &snap, principal, login_bytes)?;
            Ok(buf.len() as u64)
        }
        SLOT_MEM => {
            if !c.offset.is_multiple_of(4096) {
                return Err("devproc: mem offset must be 4096-aligned");
            }
            if buf.is_empty() || !buf.len().is_multiple_of(4096) {
                return Err("devproc: mem buffer must be a non-zero 4096-multiple");
            }
            let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
            let n = hooks.write_proc_mem(pid, c.offset, buf)?;
            c.offset =
                c.offset.checked_add(n as u64).ok_or("devproc: mem offset overflow")?;
            Ok(n as u64)
        }
        SLOT_AEAD_STAGE => {
            let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
            let rec = proc_mig::AeadStageRecord::decode(buf)?;
            hooks.stage_aead_page(pid, &rec)?;
            Ok(buf.len() as u64)
        }
        SLOT_SEGMENTS => {
            let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
            let layout = proc_mig::MigSegmentsLayout::decode(buf)?;
            hooks.install_mig_segments(pid, &layout)?;
            Ok(buf.len() as u64)
        }
        SLOT_CTL => {
            let text = core::str::from_utf8(buf).map_err(|_| "devproc: ctl write is not utf8")?;
            let mut it = text.split_whitespace();
            let (verb, arg, extra) = (it.next(), it.next(), it.next());
            match verb {
                // Only the hostowner may raise priority above PriNormal.
                Some("pri") | Some("fixedpri") => {
                    if extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let Some(arg) = arg else {
                        return Err("devproc: ctl pri needs a decimal number");
                    };
                    let v: u32 =
                        arg.parse().map_err(|_| "devproc: ctl pri needs a decimal number")?;
                    if v > PRI_NORMAL && !is_eve() {
                        return Err("devproc: pri above PriNormal requires the hostowner");
                    }
                    let hooks = proc_hooks()?;
                    (hooks.set_pri)(pid, v)?;
                    Ok(buf.len() as u64)
                }
                // Private processes are excluded from migration.
                Some("private") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_hooks()?;
                    (hooks.set_private)(pid)?;
                    Ok(buf.len() as u64)
                }
                // The donor's CMkill: `sys: killed`, which no handler can
                // catch (Proc_exitme + NExit).
                Some("kill") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_hooks()?;
                    (hooks.kill)(pid)?;
                    Ok(buf.len() as u64)
                }
                // Compatibility no-op; this verb does not set PROC_SEC_NOSWAP.
                Some("noswap") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    Ok(buf.len() as u64)
                }
                // "waitstop" (the donor's CMwaitstop, `procstopwait`): the
                // write returns when the addressed process has stopped or
                // exited.  r9 has no stop, so it returns when the process
                // has exited, however it exited — a thread's join is made
                // of it. One waiter at a time, the donor's
                // `p->pdbg`; the wait itself is the arch side's, and a
                // process that is already gone is found so at once.
                Some("waitstop") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_hooks()?;
                    (hooks.waitstop)(pid)?;
                    Ok(buf.len() as u64)
                }
                // Migration verbs arm/disarm dirty tracking
                // and park/wake the whole RFMEM thread group.  No arch
                // backend means the clean "not supported" refusal.
                Some("dirtylog") => {
                    if extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let enabled = match arg {
                        Some("on") => true,
                        Some("off") => false,
                        _ => return Err("devproc: ctl dirtylog needs on or off"),
                    };
                    let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                    hooks.set_dirty_tracking(pid, enabled)?;
                    Ok(buf.len() as u64)
                }
                Some("freeze") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                    hooks.freeze_group(pid)?;
                    Ok(buf.len() as u64)
                }
                    Some("thaw") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                    hooks.thaw_group(pid)?;
                    Ok(buf.len() as u64)
                }
                Some("commit") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                    hooks.commit_mig_container(pid)?;
                    Ok(buf.len() as u64)
                }
                Some("reap") => {
                    if arg.is_some() || extra.is_some() {
                        return Err("devproc: malformed ctl write");
                    }
                    let hooks = proc_mig::hooks().ok_or(proc_mig::MIG_NOT_SUPPORTED)?;
                    hooks.reap_frozen_group(pid)?;
                    Ok(buf.len() as u64)
                }
                _ => Err("devproc: unknown ctl verb"),
            }
        }
        _ => Err("devproc: write of a read-only file"),
    }
}

#[cfg(test)]
mod term_note_tests {
    use super::*;
    use std::sync::{Mutex, Once};

    static POSTS: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());
    static ONCE: Once = Once::new();

    fn stub_noteid(pid: u64) -> Result<u64> {
        if pid == 7 { Ok(70) } else { Err("devproc: no such process") }
    }
    fn stub_post(noteid: u64, msg: &[u8]) {
        POSTS.lock().unwrap().push((noteid, msg.to_vec()));
    }
    fn stub_current() -> u64 {
        1
    }

    #[test]
    fn notepg_term_is_delivered_as_the_term_note_without_newline() {
        ONCE.call_once(|| {
            set_note_group_hooks(NoteGroupHooks {
                noteid: stub_noteid,
                post: stub_post,
                current: stub_current,
            })
        });
        let root = attach();
        let dir = walk(&root, b"7").unwrap();
        let chan = walk(&dir, b"notepg").unwrap();
        let mut fd = open(&chan, OWRITE).unwrap();
        assert_eq!(write(&mut fd, b"term\n"), Ok(5));
        assert_eq!(write(&mut fd, b"term"), Ok(4));
        assert_eq!(write(&mut fd, b"hangup"), Ok(6));
        let posts = POSTS.lock().unwrap();
        assert_eq!(
            &posts[posts.len() - 3..],
            &[
                (70, b"term".to_vec()),
                (70, b"term".to_vec()),
                (70, b"hangup".to_vec()),
            ]
        );
    }
}
