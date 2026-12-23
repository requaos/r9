use crate::mcslock::{Lock, LockNode};

const fn ctrl(b: u8) -> u8 {
    b - b'@'
}

const BACKSPACE: u8 = ctrl(b'H');
const DELETE: u8 = 0x7F;
const CTLD: u8 = ctrl(b'D');
const CTLU: u8 = ctrl(b'U');

// ---------------------------------------------------------------------------
// `FILES` supplies the root walk and directory listing. The preopened
// console descriptors use qid 1; `mnt/ctl` delegates to the mesh device.
// ---------------------------------------------------------------------------

/// Plan 9 Qid type bytes (sys/include/libc.h).
const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

/// Qid path values for the devcons files.
pub(crate) const QID_ROOT: u64 = 0;
/// The synthetic `/dev/mnt` directory: one `ctl` entry delegating to the
/// mesh device.
pub(crate) const QID_MNT: u64 = 14;
pub(crate) const QID_CONS: u64 = 1;
pub(crate) const QID_NULL: u64 = 2;
/// The per-proc user file (the donor's Quser): 0666; a read is
/// `readstr(up->user)`, and a write of exactly "none" is `userwrite`.
pub(crate) const QID_USER: u64 = 3;
pub(crate) const QID_HOSTOWNER: u64 = 4;
/// The time file (settime's OWRITE target).
pub(crate) const QID_TIME: u64 = 5;
/// The consctl file — "rawon"/"rawoff" writes flip the
/// cooked/raw input mode; reads report the current mode word (the donor's
/// consctl is write-only 0220; here reads report the
/// current mode word).
pub(crate) const QID_CONSCTL: u64 = 6;
/// The pid file
/// (the donor devcons.c's Qpid) — a read returns the OPERATING proc's
/// pid as decimal ASCII via the injected current-pid hook (the
/// devproc-style dependency inversion; proc.rs's current_pid).  libc's
/// getpid() reads it (`open("#c/pid")` + atol), which is what lets
/// init's `#p/%d/ctl` "pri 10" write name the REAL pid instead of 0.
pub(crate) const QID_PID: u64 = 7;
/// Read-only ChaCha20 stream, seeded via the architecture hooks.
pub(crate) const QID_RANDOM: u64 = 8;
/// `urandom` reads from the same generator as `random`.
pub(crate) const QID_URANDOM: u64 = 9;
/// The sysstat file (Plan 9 cons(3)): one line of ten NUMSIZE fields per
/// online processor; a write resets the counts. See `#c/swap` for eviction.
pub(crate) const QID_SYSSTAT: u64 = 10;
/// `bintime` returns three native-endian u64s from one clock sample:
/// epoch nanoseconds, fast ticks and frequency in Hz. Neither reads nor
/// writes change the offset (cons(3)).
pub(crate) const QID_BINTIME: u64 = 11;
/// One `#c/bintime` record: three 8-byte numbers.
const BINTIME_LEN: u64 = 24;
/// Swap status and pager counters. `start` kicks the pager; only the
/// hostowner may detach or supply a decimal fd to the `attach_fd` hook.
/// An fd write without registered hooks returns `NO_BLOCK_DEVICE_MSG`.
pub(crate) const QID_SWAP: u64 = 12;
/// System name, empty until written. A write strips one trailing newline.
pub(crate) const QID_SYSNAME: u64 = 13;
const QID_PRINCIPAL: u64 = 15;
/// The 32-byte hardware platform seed (`/dev/platformseed`): a read-only
/// file, stable for the life of the boot, fed by the arch entropy hook.
pub(crate) const QID_PLATFORMSEED: u64 = 16;
/// Write-only reboot request (`#c/reboot`), the target of `reboot(8)` and
/// `r9-rebuild`'s post-factory-reset reboot.  The arch registers the actual
/// reset hook before the first exec.
pub(crate) const QID_REBOOT: u64 = 17;

/// attach: the devcons root chan (one console tree this era — the attach
/// spec is empty, the devroot attach precedent).
pub fn attach() -> crate::dat::Chan {
    crate::dat::Chan::new(
        crate::dat::DEV_CONS,
        crate::dat::Qid { path: QID_ROOT, vers: 0, typ: QTDIR },
        0,
    )
}

/// The hostowner string (the sane-default contract): the glenda no-op's
/// guarded `#c/hostowner` write stores here; reads return the stored
/// bytes, or the eve default ("glenda") until the first write (the
/// donor's `readstr(eve)`).  The mcslock static-publish idiom; syscall
/// context only.
static HOSTOWNER: Lock<alloc::vec::Vec<u8>> = Lock::new("hostowner", alloc::vec::Vec::new());

/// The `#c/time` file's record length (the donor's dirtab:
/// NUMSIZE + 3*VLNUMSIZE — seconds in a NUMSIZE field, the rest in
/// 22-byte fields).
const TIME_LEN: u64 = NUMSIZE as u64 + 3 * VLNUMSIZE as u64;
/// The binary time's big-number field width (the donor's VLNUMSIZE).
const VLNUMSIZE: usize = 22;
const NSEC_PER_SEC: u64 = 1_000_000_000;

/// The `#c/sysname` store: the system's name, empty until the first
/// write (the donor's `sysname == nil`) and replaced by each one.
static SYSNAME: Lock<alloc::vec::Vec<u8>> = Lock::new("sysname", alloc::vec::Vec::new());

/// The per-file static metadata (name, qid, mode) — the walk table and the
/// directory listing share it. Dynamic lengths are computed at read/stat time.
const FILES: [(&[u8], u64, u32); 17] = [
    (b"cons", QID_CONS, 0o666),
    (b"null", QID_NULL, 0o666),
    (b"user", QID_USER, 0o666),
    (b"hostowner", QID_HOSTOWNER, 0o664),
    (b"time", QID_TIME, 0o664),
    (b"consctl", QID_CONSCTL, 0o664),
    (b"pid", QID_PID, 0o444),
    (b"random", QID_RANDOM, 0o444),
    (b"urandom", QID_URANDOM, 0o444),
    (b"sysstat", QID_SYSSTAT, 0o666),
    (b"bintime", QID_BINTIME, 0o664),
    (b"swap", QID_SWAP, 0o664),
    (b"sysname", QID_SYSNAME, 0o664),
    (b"mnt", QID_MNT, 0o555),
    (b"principal", QID_PRINCIPAL, 0o444),
    (b"platformseed", QID_PLATFORMSEED, 0o444),
    (b"reboot", QID_REBOOT, 0o664),
];

/// The arch-side current-pid hook for the pid file (the devproc
/// set_post_hook idiom — port cannot see PROC_TABLE).  Registered once
/// at boot before the first exec (main.rs, dev_exec — NOT virt-gated, so
/// #c/pid answers on every dev_exec platform); a read before
/// registration errors loudly (a pre-exec getpid() is a boot bug).
static PID_HOOK: Lock<Option<fn() -> u64>> = Lock::new("conspid", None);

/// Register the arch-side current-pid hook.  A second registration is a
/// boot bug.
pub fn set_pid_hook(hook: fn() -> u64) {
    let node = LockNode::new();
    let mut guard = PID_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: pid hook registered twice");
    *guard = Some(hook);
}

/// The arch's `renameuser(old, new)` (Harvey port/proc.c): every proc whose
/// user is `old` becomes `new`.  The hostowner write calls it.
pub type RenameUserHook = fn(&[u8], &[u8]);

static RENAME_USER_HOOK: Lock<Option<RenameUserHook>> = Lock::new("consrename", None);

/// Register the arch-side `renameuser` hook.  A second registration is a
/// boot bug.
pub fn set_rename_user_hook(hook: RenameUserHook) {
    let node = LockNode::new();
    let mut guard = RENAME_USER_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: rename hook registered twice");
    *guard = Some(hook);
}

/// The arch-side reset hook for `#c/reboot`.
pub type RebootHook = fn() -> crate::Result<()>;

static REBOOT_HOOK: Lock<Option<RebootHook>> = Lock::new("consreboot", None);

/// Register the arch-side reboot hook.  A second registration is a boot bug.
pub fn set_reboot_hook(hook: RebootHook) {
    let node = LockNode::new();
    let mut guard = REBOOT_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: reboot hook registered twice");
    *guard = Some(hook);
}

/// The arch frame pools' cardinalities, for `#c/swap` (MEM-15
/// diagnostics: a pressure run can show the pool was genuinely exhausted and
/// how much reclaim returned to it).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PoolSnapshot {
    pub clean: u64,
    pub dirty: u64,
    pub active: u64,
    pub pinned: u64,
}

/// The arch-side frame-pool hook (port cannot see the PageAlloc instance).
static POOL_HOOK: Lock<Option<fn() -> PoolSnapshot>> = Lock::new("conspool", None);

/// Register the arch-side frame-pool snapshot hook.  A second registration
/// is a boot bug.
pub fn set_pool_stats_hook(hook: fn() -> PoolSnapshot) {
    let node = LockNode::new();
    let mut guard = POOL_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: pool stats hook registered twice");
    *guard = Some(hook);
}

fn pool_snapshot() -> Option<PoolSnapshot> {
    let node = LockNode::new();
    let hook = *POOL_HOOK.lock(&node);
    hook.map(|hook| hook())
}

/// The arch-side 2 MiB block-class stats hook (`#c/swap`, MEM-24).
static BLOCK_HOOK: Lock<Option<fn() -> crate::palloc::BlockStats>> = Lock::new("consblocks", None);

/// Register the arch-side 2 MiB block-class stats hook.  A second
/// registration is a boot bug.
pub fn set_block_stats_hook(hook: fn() -> crate::palloc::BlockStats) {
    let node = LockNode::new();
    let mut guard = BLOCK_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: block stats hook registered twice");
    *guard = Some(hook);
}

fn block_snapshot() -> crate::palloc::BlockStats {
    let node = LockNode::new();
    let hook = *BLOCK_HOOK.lock(&node);
    hook.map_or_else(crate::palloc::block_event_stats, |h| h())
}

// ---------------------------------------------------------------------------
// `#c/bintime` reports the wall
// clock in the donor's shape — nanoseconds since the epoch, the fast
// clock's ticks, and the fast clock's frequency, as cons(3) numbers them.
// port cannot see an architecture's RTC anchor or counter, so the
// architecture registers one hook at boot (the pid hook's idiom); the
// first two numbers come from one call, so a reader holds one instant.
// ---------------------------------------------------------------------------

/// What one `#c/bintime` read reports: nanoseconds since the epoch, the
/// fast clock's ticks, and the fast clock's frequency in Hz.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BinTime {
    pub nsec: u64,
    pub ticks: u64,
    pub hz: u64,
}

/// The arch-side clock hook: what `#c/bintime` answers now, or `None`
/// where the machine has no clock.  Registered once at boot beside the pid
/// hook; a read before registration, or a `None` answer, errors loudly.
pub type ClockHook = fn() -> Option<BinTime>;

static CLOCK_HOOK: Lock<Option<ClockHook>> = Lock::new("consclock", None);

pub(crate) fn unix_seconds() -> crate::Result<u64> {
    let clock = (*CLOCK_HOOK.lock(&LockNode::new())).ok_or("no clock")?;
    Ok(clock().ok_or("no wall time")?.nsec / 1_000_000_000)
}

/// Register the arch-side clock hook.  A second registration is a boot
/// bug.
pub fn set_clock_hook(hook: ClockHook) {
    let node = LockNode::new();
    let mut guard = CLOCK_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: clock hook registered twice");
    *guard = Some(hook);
}

/// The arch-side clock's other half: apply one of
/// `#c/bintime`'s three writes to the clock — `Err` with the kernel's
/// words when it cannot.  Registered once at boot beside the reading
/// hook; a write with none registered errors loudly.
pub type ClockAdjustHook = fn(crate::tod::Adjust) -> crate::Result<()>;

static CLOCK_ADJUST_HOOK: Lock<Option<ClockAdjustHook>> = Lock::new("consclockset", None);

/// Register the arch-side clock's write hook.  A second registration is a
/// boot bug.
pub fn set_clock_adjust_hook(hook: ClockAdjustHook) {
    let node = LockNode::new();
    let mut guard = CLOCK_ADJUST_HOOK.lock(&node);
    assert!(guard.is_none(), "devcons: clock adjust hook registered twice");
    *guard = Some(hook);
}

/// Native byte order is little-endian on both supported targets.
fn bintime_bytes(clock: BinTime) -> [u8; 24] {
    let mut bytes = [0u8; 24];
    bytes[0..8].copy_from_slice(&clock.nsec.to_ne_bytes());
    bytes[8..16].copy_from_slice(&clock.ticks.to_ne_bytes());
    bytes[16..24].copy_from_slice(&clock.hz.to_ne_bytes());
    bytes
}

/// A `#c/bintime` read: as many WHOLE numbers of the record as `buf`
/// holds, always from its start (cons(3): a read does not affect the
/// offset — the caller never seeks back to zero).  A buffer too small for
/// all three gets the leading ones whole, as the donor's reader serves
/// them: 24 bytes or more all three, 16 the nanoseconds and the ticks, 8
/// the nanoseconds, fewer none (the read returns zero).
fn bintime_read(buf: &mut [u8]) -> crate::Result<u64> {
    let node = LockNode::new();
    let hook = *CLOCK_HOOK.lock(&node);
    let hook = hook.ok_or("devcons: clock hook not registered")?;
    let clock = hook().ok_or("devcons: no clock")?;
    let record = bintime_bytes(clock);
    let n = if buf.len() >= 24 {
        24
    } else if buf.len() >= 16 {
        16
    } else if buf.len() >= 8 {
        8
    } else {
        0
    };
    buf[..n].copy_from_slice(&record[..n]);
    Ok(n as u64)
}

/// The binary time is the hostowner's to write (the donor's file is 0664,
/// eve's): what a write-open and a write both ask.  r9's open path holds
/// no file mode against the user, so the rule is asked here — the
/// hostowner file's precedent, `iseve` first — and again at the write,
/// which may come through a descriptor opened to read.
pub(crate) const EBINTIMEPERM: &str = "devcons: bintime is the hostowner's to write";

/// The old `#c/time` file is 0664 too (the donor's `conswrite Qtime`
/// gate): the same hostowner-only write rule.
pub(crate) const ETIMEPERM: &str = "devcons: time is the hostowner's to write";

/// A write to `#c/bintime`: one
/// of the three commands of cons(3), in the processor's native byte
/// order — `'n'` and eight bytes set the time, `'d'` and twelve trim it
/// over a period, `'f'` and eight set the clock's rate — handed to the
/// clock's hook.  What the command took is what the write answers (what
/// stands after it is not the file's), and the offset is not moved, as a
/// read does not move it.
fn bintime_write(buf: &[u8]) -> crate::Result<u64> {
    if !iseve()? {
        return Err(EBINTIMEPERM);
    }
    let (adjust, taken) = crate::tod::parse(buf)?;
    let node = LockNode::new();
    let hook = *CLOCK_ADJUST_HOOK.lock(&node);
    let hook = hook.ok_or(crate::tod::ENOCLOCK)?;
    hook(adjust)?;
    Ok(taken as u64)
}

// ---------------------------------------------------------------------------
// `#c/time` — the donor's readtime/writetime (devcons.c:1243-1282).  The
// file reports what `todget` and `fastticks` answer in four fixed-width
// fields — seconds, nanoseconds, ticks, the fast clock's frequency — and
// a write of positive decimal seconds sets the clock.  r9's clock lives
// behind the same hooks as `#c/bintime`; the record is the donor's
// native-byte-order text here, so no byte-order question arises.
// ---------------------------------------------------------------------------

/// One fixed-width decimal field, right-aligned one short of `width`, then
/// the separating space (devcons.c's `%*lud ` shape).
fn time_field(out: &mut alloc::vec::Vec<u8>, val: u64, width: usize) {
    out.extend_from_slice(alloc::format!("{:>width$} ", val, width = width - 1).as_bytes());
}

/// The `#c/time` record (readtime): seconds since the epoch, nanoseconds,
/// the fast clock's ticks, its frequency, in the donor's field widths.
fn time_content() -> crate::Result<alloc::vec::Vec<u8>> {
    let node = LockNode::new();
    let hook = *CLOCK_HOOK.lock(&node);
    let hook = hook.ok_or("devcons: clock hook not registered")?;
    let clock = hook().ok_or("devcons: no clock")?;
    let mut out = alloc::vec::Vec::with_capacity(TIME_LEN as usize);
    time_field(&mut out, clock.nsec / NSEC_PER_SEC, NUMSIZE);
    time_field(&mut out, clock.nsec, VLNUMSIZE);
    time_field(&mut out, clock.ticks, VLNUMSIZE);
    time_field(&mut out, clock.hz, VLNUMSIZE);
    debug_assert_eq!(out.len() as u64, TIME_LEN);
    Ok(out)
}

/// The donor's `strtol(s, 0, 0)` over a bounded write: optional leading
/// whitespace and sign, base auto-detected (0x/0X hex, leading 0 octal),
/// leading digits accumulated and trailing bytes ignored.  A negative or
/// malformed value is None (the caller's Ebadtimectl, the donor's `i <= 0`
/// and parse failure).
fn parse_strtol(buf: &[u8]) -> Option<u64> {
    let mut at = 0usize;
    while at < buf.len() && buf[at].is_ascii_whitespace() {
        at += 1;
    }
    let mut negative = false;
    if at < buf.len() && (buf[at] == b'+' || buf[at] == b'-') {
        negative = buf[at] == b'-';
        at += 1;
    }
    let mut radix = 10u64;
    if at + 1 < buf.len() && buf[at] == b'0' && (buf[at + 1] | 0x20) == b'x' {
        radix = 16;
        at += 2;
    } else if at < buf.len() && buf[at] == b'0' {
        radix = 8;
    }
    let start = at;
    let mut val = 0u64;
    while at < buf.len() {
        let digit = match buf[at] {
            b'0'..=b'9' => u64::from(buf[at] - b'0'),
            b'a'..=b'f' => u64::from(buf[at] - b'a') + 10,
            b'A'..=b'F' => u64::from(buf[at] - b'A') + 10,
            _ => break,
        };
        if digit >= radix {
            break;
        }
        val = val.checked_mul(radix)?.checked_add(digit)?;
        at += 1;
    }
    if at == start || negative { None } else { Some(val) }
}

/// A `#c/time` write (writetime): positive decimal seconds become the
/// wall clock's epoch, through the same adjust hook `#c/bintime`'s 'n'
/// command uses.  The write answers its bytes; the clock's later reading
/// is not the file's.
fn time_write(buf: &[u8]) -> crate::Result<u64> {
    if !iseve()? {
        return Err(ETIMEPERM);
    }
    if buf.len() >= 13 {
        return Err(crate::tod::EBADTIMECTL);
    }
    let sec = parse_strtol(buf).ok_or(crate::tod::EBADTIMECTL)?;
    if sec == 0 {
        return Err(crate::tod::EBADTIMECTL);
    }
    let nsec = sec.checked_mul(NSEC_PER_SEC).ok_or(crate::tod::EBADTIMECTL)?;
    let node = LockNode::new();
    let hook = *CLOCK_ADJUST_HOOK.lock(&node);
    let hook = hook.ok_or(crate::tod::ENOCLOCK)?;
    hook(crate::tod::Adjust::Nanoseconds(nsec))?;
    Ok(buf.len() as u64)
}

// ---------------------------------------------------------------------------
// The per-process user: /dev/user and devcap's
// eve gate + capuse's user mutation all consult the CURRENT process's
// user through these injected hooks (the devsrv ResolveHook idiom —
// port cannot see the arch proc table).  Registered once at boot
// before the first exec (main.rs, beside set_pid_hook — NOT dev-gated:
// every dev_exec platform serves #c/user); a read before registration
// errors loudly (a pre-exec user read is a boot bug).
// ---------------------------------------------------------------------------

/// The arch-side current-user hooks: `current` returns the operating
/// proc's user bytes (no trailing newline — the serve rule below);
/// `set` mutates them (devcap capuse's success path — the donor's
/// `kstrdup(&up->user, to)`, the first r9 kernel uid mutation).
#[derive(Clone, Copy)]
pub struct UserHooks {
    pub current: fn() -> alloc::vec::Vec<u8>,
    pub set: fn(alloc::vec::Vec<u8>),
}

static USER_HOOKS: Lock<Option<UserHooks>> = Lock::new("userhooks", None);

/// Register the arch-side current-user hooks.  A second registration is
/// a boot bug.
pub fn set_user_hooks(hooks: UserHooks) {
    let node = LockNode::new();
    let mut guard = USER_HOOKS.lock(&node);
    assert!(guard.is_none(), "devcons: user hooks registered twice");
    *guard = Some(hooks);
}

fn user_hooks() -> crate::Result<UserHooks> {
    let node = LockNode::new();
    USER_HOOKS.lock(&node).ok_or("devcons: user hooks not registered")
}

/// The current proc's user bytes — the /dev/user serve, devcap's
/// user-match read, and the eve comparison all go through here.
pub fn current_user() -> crate::Result<alloc::vec::Vec<u8>> {
    Ok((user_hooks()?.current)())
}

/// Change the current user's name after `capuse` or a `none` write to `#c/user`.
pub fn set_current_user(user: alloc::vec::Vec<u8>) -> crate::Result<()> {
    (user_hooks()?.set)(user);
    Ok(())
}

/// The eve gate (the donor sysauth.c `iseve`: `strcmp(eve, up->user)
/// == 0` — eve and the hostowner are the SAME string in the donor;
/// hostownerwrite sets both).  The comparison base is the HOSTOWNER
/// static, DEFAULTING to the seeded `glenda` until the first
/// `#c/hostowner` write: the donor's boot chain writehostowner precedes
/// every devcap use, and r9's no-boot(8) venues (the substrate
/// profile's first exec is the marker itself) ride the same sane
/// default the /dev/user seed carries — /dev/hostowner READS stay
/// byte-identical (EOF until written).
pub fn iseve() -> crate::Result<bool> {
    let base = {
        let node = LockNode::new();
        let stored = HOSTOWNER.lock(&node);
        if stored.is_empty() { b"glenda".to_vec() } else { stored.clone() }
    };
    Ok(current_user()? == base)
}

pub(crate) fn current_pid() -> crate::Result<u64> {
    let hook = {
        let node = LockNode::new();
        *PID_HOOK.lock(&node)
    };
    let Some(hook) = hook else {
        return Err("devcons: pid hook not registered");
    };
    Ok(hook())
}

fn principal_content() -> crate::Result<alloc::vec::Vec<u8>> {
    Ok(crate::principal::of(current_pid()?).map(|p| p.to_text()).unwrap_or_default())
}

fn pid_content() -> crate::Result<alloc::vec::Vec<u8>> {
    let mut pid = current_pid()?;
    let mut out = alloc::vec::Vec::new();
    if pid == 0 {
        out.push(b'0');
    }
    while pid > 0 {
        out.insert(0, b'0' + (pid % 10) as u8);
        pid /= 10;
    }
    Ok(out)
}

/// The pid file's current length (for stat/dir listings) — 0 before the
/// hook registers (pre-exec; no #c listing happens then).
fn pid_len() -> u64 {
    pid_content().map(|c| c.len() as u64).unwrap_or(0)
}

/// The width of a `#c/sysstat` number's field, the donor's `NUMSIZE`
/// (portdat.h): the number right-aligned one short of it, then a space
/// (devcons.c's `readnum`).
const NUMSIZE: usize = 12;

/// One number in a `#c/sysstat` field.
fn readnum(out: &mut alloc::vec::Vec<u8>, val: u64) {
    out.extend_from_slice(alloc::format!("{:>width$} ", val, width = NUMSIZE - 1).as_bytes());
}

/// Plan 9's `#c/sysstat` (cons(3)): one line per processor, ten numbers —
/// the processor's index, its context switches, interrupts, system calls
/// and page faults, TLB faults, TLB purges, the load average, the idle
/// time and the interrupt time.  The counts are the processor's own
/// (`smp::count`), from boot or from the last write (`write`, which
/// resets them); the load is the decayed milli-CPU average and the two
/// times are percentages (SMP-14).  TLB faults stand at 0: both
/// architectures' TLBs are hardware's, so a mapping that is present
/// never faults.
fn sysstat_cpus(out: &mut alloc::vec::Vec<u8>) {
    for id in 0..crate::smp::num_online_cpus() {
        let Some(counts) = crate::smp::cpu_counts(id) else { break };
        for value in [
            id as u64,
            counts.context_switches,
            counts.interrupts,
            counts.syscalls,
            counts.page_faults,
            0,
            counts.tlb_purges,
            counts.load_milli,
            counts.idle_pct,
            counts.irq_pct,
        ] {
            readnum(out, value);
        }
        out.push(b'\n');
    }
}

/// The `#c/sysstat` content: Plan 9's, and nothing else — one line per
/// processor — so that a line count is the processor count, as Plan 9's
/// own `cpurc` takes it (`wc -l </dev/sysstat`).
fn sysstat_content() -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec::Vec::new();
    sysstat_cpus(&mut out);
    out
}

/// r9's memory counters, the last lines of `#c/swap`: the lock-free
/// evictor counters (MEM-07, D-17), the `palloc.hash` contents (MEM-16
/// diagnostics), the pool (with the arch's hook) and the 2 MiB blocks
/// (MEM-24).  Read by name — `bigblock` finds `blocks free=`, the gates
/// find `evictor:` — so where they stand in the file is free.
fn memory_counters(out: &mut alloc::vec::Vec<u8>) {
    let stats = crate::palloc::evictor_stats();
    out.extend_from_slice(
        alloc::format!(
            "evictor: dropped_text={} dropped_data={} pinned_skipped={} evict_calls={} reclaimed={} free_failures={}\n",
            stats.dropped_text,
            stats.dropped_data,
            stats.pinned_skipped,
            stats.evict_calls,
            stats.reclaimed,
            stats.free_failures
        )
        .as_bytes(),
    );
    let cache = crate::palloc::cache_stats();
    out.extend_from_slice(
        alloc::format!(
            "palloc.hash: entries={} droppable={} inserts={} hits={} misses={} insert_failures={}\n",
            cache.entries,
            cache.droppable,
            cache.inserts,
            cache.hits,
            cache.misses,
            cache.insert_failures
        )
        .as_bytes(),
    );
    if let Some(pool) = pool_snapshot() {
        out.extend_from_slice(
            alloc::format!(
                "palloc.pool: clean={} dirty={} active={} pinned={}\n",
                pool.clean,
                pool.dirty,
                pool.active,
                pool.pinned
            )
            .as_bytes(),
        );
    }
    let blocks = block_snapshot();
    out.extend_from_slice(
        alloc::format!(
            "blocks free={} reserve={} promotions={} demotions={} block_out={} block_in={} no_block={}\n",
            blocks.free,
            blocks.reserve,
            blocks.promotions,
            blocks.demotions,
            blocks.block_out,
            blocks.block_in,
            blocks.no_block,
        )
        .as_bytes(),
    );
}

/// The sysstat file's current length (for stat/dir listings).
fn sysstat_len() -> u64 {
    sysstat_content().len() as u64
}

// ---------------------------------------------------------------------------
// `#c/swap` status and control.
// ---------------------------------------------------------------------------

/// Point-in-time memory, zram, and pager snapshot rendered by `#c/swap`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwapSnapshot {
    pub total_mem_bytes: u64,
    pub kernel_pages: u64,
    pub user_used_pages: u64,
    pub user_total_pages: u64,
    pub swap_used_pages: u64,
    pub swap_total_pages: u64,
    pub kheap_used_bytes: u64,
    pub kheap_max_bytes: u64,
    pub zram_bytes: u64,
    pub zram_arenas: u64,
    pub passes: u64,
    pub pages_out: u64,
    pub pages_in: u64,
    pub incompressible: u64,
    pub swap_full: u64,
    pub quarantine_len: u64,
    pub epoch_seq: u64,
    pub tier2_used: u64,
    pub tier2_cap: u64,
    pub tier2_spills: u64,
    pub tier2_faults: u64,
    pub tier2_mac_errors: u64,
    pub tier2_discards: u64,
}

/// Architecture hooks backing `#c/swap` reads and writes.
#[derive(Clone, Copy)]
pub struct SwapHooks {
    pub snapshot: fn() -> SwapSnapshot,
    pub kick_pager: fn(),
    pub attach_fd: fn(u32) -> crate::Result<()>,
    pub detach: fn() -> crate::Result<()>,
}

static SWAP_HOOKS: Lock<Option<SwapHooks>> = Lock::new("swaphooks", None);

/// Register the `#c/swap` hooks once during boot.
pub fn set_swap_hooks(hooks: SwapHooks) {
    let node = LockNode::new();
    let mut guard = SWAP_HOOKS.lock(&node);
    *guard = Some(hooks);
}

fn swap_hooks() -> Option<SwapHooks> {
    let node = LockNode::new();
    *SWAP_HOOKS.lock(&node)
}

/// Render the `#c/swap` status text: donor's seven lines first, then r9's
/// compressed pool and pager lines (MEM-22, D-03), then r9's memory
/// counters (`memory_counters`).
fn swap_content() -> alloc::vec::Vec<u8> {
    let snap = swap_hooks().map(|h| (h.snapshot)()).unwrap_or_default();
    let mut out = alloc::format!(
        "{} memory\n4096 pagesize\n{} kernel\n{}/{} user\n{}/{} swap\n{}/{} kernel malloc\n0/0 kernel draw\nzram: bytes={} arenas={}\npager: passes={} out={} in={} incompressible={} full={} quarantine={} epoch={}\ntier2: used={} cap={} spills={} faults={} mac_errors={} discards={}\n",
        snap.total_mem_bytes,
        snap.kernel_pages,
        snap.user_used_pages,
        snap.user_total_pages,
        snap.swap_used_pages,
        snap.swap_total_pages,
        snap.kheap_used_bytes,
        snap.kheap_max_bytes,
        snap.zram_bytes,
        snap.zram_arenas,
        snap.passes,
        snap.pages_out,
        snap.pages_in,
        snap.incompressible,
        snap.swap_full,
        snap.quarantine_len,
        snap.epoch_seq,
        snap.tier2_used,
        snap.tier2_cap,
        snap.tier2_spills,
        snap.tier2_faults,
        snap.tier2_mac_errors,
        snap.tier2_discards,
    )
    .into_bytes();
    memory_counters(&mut out);
    out
}

fn swap_len() -> u64 {
    swap_content().len() as u64
}

/// The donor's swap fd write form (`conswrite Qswap`): its first byte
/// must be a digit, and `strtoul` takes the leading decimal run, ignoring
/// whatever follows.  A leading non-digit is Ebadarg; overflow is the
/// same (the donor's fdtochan would refuse the wrapped value).
fn parse_decimal_fd(buf: &[u8]) -> Option<u32> {
    let first = *buf.first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let mut val: u32 = u32::from(first - b'0');
    for &b in &buf[1..] {
        if !b.is_ascii_digit() {
            break;
        }
        val = val.checked_mul(10)?.checked_add(u32::from(b - b'0'))?;
    }
    Some(val)
}

/// Walk a single name component from the devcons root.
pub fn walk(c: &crate::dat::Chan, name: &[u8]) -> crate::Result<crate::dat::Chan> {
    if c.qid.typ != QTDIR || (c.qid.path != QID_ROOT && c.qid.path != QID_MNT) {
        return Err("devcons: walk of a non-directory");
    }
    if name.is_empty() || name.contains(&b'/') {
        return Err("devcons: walk takes a single name component");
    }
    if c.qid.path == QID_MNT {
        if name == b"ctl" {
            return Ok(crate::mesh::ctl_chan());
        }
        return Err("devcons: name not found");
    }
    let typ = if name == b"mnt" { QTDIR } else { QTFILE };
    let Some((_, qid, _)) = FILES.iter().find(|(n, _, _)| *n == name) else {
        return Err("devcons: name not found");
    };
    let mut nc = crate::dat::Chan::new(
        crate::dat::DEV_CONS,
        crate::dat::Qid { path: *qid, vers: 0, typ },
        0,
    );
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Directories, pid, random and urandom require OREAD. Non-read opens of
/// time, bintime and sysname require eve. The hostowner file checks eve
/// at write time.
pub fn open(c: &crate::dat::Chan, mode: u32) -> crate::Result<crate::dat::Chan> {
    if c.qid.path == QID_PRINCIPAL && mode != crate::dat::OREAD {
        return Err("devcons: principal is read-only");
    }
    if c.qid.typ == QTDIR && mode != crate::dat::OREAD {
        return Err("devcons: directory opens OREAD only");
    }
    if (c.qid.path == QID_PID
        || c.qid.path == QID_RANDOM
        || c.qid.path == QID_URANDOM
        || c.qid.path == QID_PLATFORMSEED)
        && mode != crate::dat::OREAD
    {
        return Err("devcons: pid/random/urandom/platformseed are read-only");
    }
    if c.qid.path == QID_BINTIME && mode != crate::dat::OREAD && !iseve()? {
        return Err(EBINTIMEPERM);
    }
    if c.qid.path == QID_TIME && mode != crate::dat::OREAD && !iseve()? {
        return Err(ETIMEPERM);
    }
    if c.qid.path == QID_SYSNAME && mode != crate::dat::OREAD && !iseve()? {
        return Err("devcons: sysname is the hostowner's to write");
    }
    let mut nc = crate::dat::Chan::new(c.dev, c.qid, mode);
    nc.path = c.path.clone();
    Ok(nc)
}

/// The hostowner file's current length (for stat/dir listings): the
/// stored bytes, or the eve default ("glenda") while none is stored.
fn hostowner_len() -> u64 {
    let node = LockNode::new();
    let stored = HOSTOWNER.lock(&node);
    if stored.is_empty() { b"glenda".len() as u64 } else { stored.len() as u64 }
}

/// The donor's `eve` string: the written hostowner, or the glenda default
/// the iseve comparison uses while none is written.
pub fn hostowner() -> alloc::vec::Vec<u8> {
    let node = LockNode::new();
    let stored = HOSTOWNER.lock(&node);
    if stored.is_empty() { b"glenda".to_vec() } else { stored.clone() }
}

/// The consctl mode word's current length: "raw\n" or "cooked\n".
fn consctl_len() -> u64 {
    let node = LockNode::new();
    let inq = INPUT.lock(&node);
    if inq.raw { 4 } else { 7 }
}

/// The system name's current length (0 while none is stored).
fn sysname_len() -> u64 {
    let node = LockNode::new();
    SYSNAME.lock(&node).len() as u64
}

/// The current process's user, without a trailing newline (the donor's Quser
/// read is `readstr(up->user)` — the bare name): init's
/// readenv("#c/user") feeds newns's `$user` → `/usr/$user` verbatim, so
/// a newline would poison the home path.  Byte-identical to the
/// const-`glenda` era for every default-seed boot (the hook source
/// seeds glenda).
fn user_content() -> crate::Result<alloc::vec::Vec<u8>> {
    current_user()
}

/// The user file's current length (for stat/dir listings) — 0 before
/// the hooks register (pre-exec; no #c listing happens then).
fn user_len() -> u64 {
    user_content().map(|c| c.len() as u64).unwrap_or(0)
}

/// One stat(5) wire record for a file (the shared StatWriter shape; the
/// 41-byte fixed part + FOUR length-prefixed strings — name, uid, gid,
/// muid: libc's statcheck walks FOUR and rejects a record that ends early,
/// convM2D.c; uid/gid/muid glenda).
fn write_stat_record(
    sb: &mut [u8],
    name: &[u8],
    qid: u64,
    mode: u32,
    length: u64,
) -> crate::Result<u64> {
    let need = 41 + (2 + name.len()) + 3 * (2 + 6); // uid/gid/muid = "glenda"
    if sb.len() < need {
        return Err("devcons: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0); // type: unused this era
    w.u32(crate::dat::DEV_CONS as u32);
    w.u8(if mode & 0x8000_0000 != 0 { QTDIR } else { QTFILE });
    w.u32(0); // vers
    w.u64(qid);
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

/// stat of a devcons chan (sys_stat/sys_fstat's dispatch).
pub fn stat(c: &crate::dat::Chan, sb: &mut [u8]) -> crate::Result<u64> {
    if c.qid.path == QID_MNT {
        return write_stat_record(sb, b"mnt", QID_MNT, 0x8000_0000 | 0o555, 0);
    }
    if c.qid.typ == QTDIR {
        // The root dir's entry (name "#c" per devattach convention).
        return write_stat_record(sb, b"#c", QID_ROOT, 0x8000_0000 | 0o555, 0);
    }
    let Some((name, qid, mode)) = FILES.iter().find(|(_, q, _)| *q == c.qid.path) else {
        return Err("devcons: stat of unknown file");
    };
    let length = if *qid == QID_HOSTOWNER {
        hostowner_len()
    } else if *qid == QID_TIME {
        TIME_LEN
    } else if *qid == QID_CONSCTL {
        consctl_len()
    } else if *qid == QID_PID {
        pid_len()
    } else if *qid == QID_USER {
        user_len()
    } else if *qid == QID_PRINCIPAL {
        principal_content().map_or(0, |s| s.len() as u64)
    } else if *qid == QID_SYSSTAT {
        sysstat_len()
    } else if *qid == QID_BINTIME {
        BINTIME_LEN
    } else if *qid == QID_PLATFORMSEED {
        32
    } else if *qid == QID_SWAP {
        swap_len()
    } else if *qid == QID_SYSNAME {
        sysname_len()
    } else {
        0
    };
    write_stat_record(sb, name, *qid, *mode, length)
}

/// Read from a devcons chan.  `offset` u64::MAX uses + advances the chan's
/// streaming offset (the pread convention).  cons reads are the read
/// path (cons_read: cooked line discipline / raw, blocking until bytes are
/// available); null reads EOF; user reads the CURRENT proc's user (the
/// per-proc serve — seeded glenda, byte-identical for default boots);
/// hostowner reads the
/// stored bytes; consctl reads the mode word; the root dir serves the
/// stat-wire listing (partinit's readparts consumes it — no sd* entries
/// exist); bintime reports the clock from its start and leaves the offset
/// where it was.
pub fn read(c: &mut crate::dat::Chan, buf: &mut [u8], offset: u64) -> crate::Result<u64> {
    let off = if offset == u64::MAX { c.offset } else { offset };
    let n = match c.qid.path {
        QID_ROOT => {
            // Concatenate one stat(5) record per FILES entry. Recompute
            // dynamic lengths each time, as for a direct stat.
            let mut listing = alloc::vec::Vec::new();
            for (name, qid, mode) in FILES {
                let start = listing.len();
                let length = if qid == QID_HOSTOWNER {
                    hostowner_len()
                } else if qid == QID_TIME {
                    TIME_LEN
                } else if qid == QID_CONSCTL {
                    consctl_len()
                } else if qid == QID_PID {
                    pid_len()
                } else if qid == QID_USER {
                    user_len()
                } else if qid == QID_PRINCIPAL {
                    principal_content().map_or(0, |s| s.len() as u64)
                } else if qid == QID_SYSSTAT {
                    sysstat_len()
                } else if qid == QID_BINTIME {
                    BINTIME_LEN
                } else if qid == QID_PLATFORMSEED {
                    32
                } else if qid == QID_SWAP {
                    swap_len()
                } else if qid == QID_SYSNAME {
                    sysname_len()
                } else {
                    0
                };
                listing.resize(start + 41 + (2 + name.len()) + 3 * (2 + 6), 0);
                write_stat_record(&mut listing[start..], name, qid, mode, length)?;
            }
            let start = (off as usize).min(listing.len());
            let avail = &listing[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        // The real console read — cooked/raw, blocks until
        // bytes are available (see the input engine below).  Cons is a
        // streaming device: the offset is ignored (the pread -1
        // convention's advance is meaningless here, like devpipe).
        QID_MNT => {
            let mut listing = alloc::vec![0u8; 41 + (2 + 3) + 3 * (2 + 6)];
            write_stat_record(&mut listing, b"ctl", crate::mesh::MESH_CTL, 0o666, 0)?;
            let start = (off as usize).min(listing.len());
            let avail = &listing[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_CONS => return cons_read(buf),
        QID_NULL => 0, // null reads EOF
        QID_USER | QID_PRINCIPAL => {
            let content = if c.qid.path == QID_USER { user_content()? } else { principal_content()? };
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_HOSTOWNER => {
            let node = LockNode::new();
            let stored = HOSTOWNER.lock(&node);
            let content: &[u8] = if stored.is_empty() { b"glenda" } else { &stored };
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_TIME => {
            // The donor's readtime record: secs, nsec, ticks, fasthz.
            let content = time_content()?;
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_CONSCTL => {
            // Report the current mode word (the donor's consctl is
            // write-only).
            let node = LockNode::new();
            let inq = INPUT.lock(&node);
            let word: &[u8] = if inq.raw { b"raw\n" } else { b"cooked\n" };
            let start = (off as usize).min(word.len());
            let avail = &word[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_PID => {
            // The operating proc's pid as decimal ASCII (libc
            // getpid's read — init's #p/N/ctl write names the real pid).
            let content = pid_content()?;
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_SYSSTAT => {
            // Plan 9's per-processor counts (cons(3)), rebuilt per call
            // from the per-cpu counters (`smp::cpu_counts`), honouring
            // `off` so `cat #c/sysstat` reaches EOF.
            let content = sysstat_content();
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        // Both random streams ignore the offset.
        QID_RANDOM | QID_URANDOM => return Ok(random_read(buf)),
        QID_PLATFORMSEED => {
            let content = platform_seed()?;
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        // Return before the offset advance, as required by cons(3).
        QID_BINTIME => return bintime_read(buf),
        QID_SWAP => {
            let content = swap_content();
            let start = (off as usize).min(content.len());
            let avail = &content[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        // The system name: the donor's readstr over the stored bytes — at
        // and past their end nothing, and nothing stored, nothing read
        // (its `if(sysname == nil) return 0`).
        QID_SYSNAME => {
            let node = LockNode::new();
            let stored = SYSNAME.lock(&node);
            let start = (off as usize).min(stored.len());
            let avail = &stored[start..];
            let n = avail.len().min(buf.len());
            buf[..n].copy_from_slice(&avail[..n]);
            n as u64
        }
        QID_REBOOT => return Err("devcons: reboot is write-only"),
        _ => return Err("devcons: read of unknown file"),
    };
    if offset == u64::MAX {
        c.offset += n;
    }
    Ok(n)
}

/// Dispatch a `#c` write. `user` accepts exactly `none` and changes the
/// calling process. Only eve can replace `hostowner` (1–127 bytes); that
/// write does not rename processes.
pub fn write(c: &mut crate::dat::Chan, buf: &[u8]) -> crate::Result<u64> {
    match c.qid.path {
        QID_CONS => Ok(crate::console::write_bytes(buf) as u64),
        QID_NULL => Ok(buf.len() as u64),
        QID_USER => {
            if buf != b"none" {
                return Err("devcons: user write takes only 'none'");
            }
            set_current_user(b"none".to_vec())?;
            Ok(4)
        }
        // cons(3): "Writing anything to sysstat resets all of the counts on
        // all processors" (devcons.c's Qsysstat arm: the six counts; the
        // load is the donor's to keep).  A count raised on its cpu as the
        // zero lands is the donor's race too: a statistic, nothing more.
        QID_SYSSTAT => {
            crate::smp::reset_cpu_counts();
            Ok(buf.len() as u64)
        }
        QID_BINTIME => bintime_write(buf),
        QID_RANDOM | QID_URANDOM => Err("devcons: random/urandom are read-only"),
        QID_HOSTOWNER => {
            // `iseve` takes HOSTOWNER itself; check before locking the store.
            if !iseve()? || crate::principal::of(current_pid()?).is_some() {
                return Err("devcons: hostowner write requires the hostowner");
            }
            if buf.is_empty() || buf.len() >= 128 {
                return Err("devcons: bad arg to hostowner write");
            }
            // Harvey hostownerwrite: renameuser(eve, buf); kstrdup(&eve,
            // buf); kstrdup(&up->user, buf).  Every proc the old eve owned,
            // the writer included, becomes the new hostowner.
            let old = hostowner();
            {
                let node = LockNode::new();
                let mut stored = HOSTOWNER.lock(&node);
                stored.clear();
                stored.extend_from_slice(buf);
            }
            let rename = {
                let node = LockNode::new();
                *RENAME_USER_HOOK.lock(&node)
            };
            if let Some(rename) = rename {
                rename(&old, buf);
            }
            set_current_user(buf.to_vec())?;
            Ok(buf.len() as u64)
        }
        QID_TIME => time_write(buf),
        QID_CONSCTL => {
            // The donor conswrite Qconsctl scan —
            // space-separated words, each PREFIX-compared (the donor's
            // strncmp(a, "rawon", 5)): "rawon" switches to raw mode (no
            // editing, no DEL interception) and completes a pending
            // partial cooked line (the donor's ch=0 flush marker);
            // "rawoff" switches back.  The prefix compare is what makes
            // the natural `echo rawon >#c/consctl` work — the word is
            // "rawon\n", which strncmp matches.  Unknown words are ignored
            // (the donor's scan shape; ctlpon/ctlpoff stay deferred with
            // Ctrl-P).
            let node = LockNode::new();
            let mut inq = INPUT.lock(&node);
            for w in buf.split(|&b| b == b' ') {
                if w.starts_with(b"rawon") {
                    inq.raw = true;
                    if !inq.line.is_empty() {
                        let line = core::mem::take(&mut inq.line);
                        inq.lines.extend(line);
                    }
                } else if w.starts_with(b"rawoff") {
                    inq.raw = false;
                }
            }
            Ok(buf.len() as u64)
        }
        QID_SWAP => {
            // The donor's `char buf[256]`: n >= sizeof buf is Egreg.
            if buf.is_empty() || buf.len() >= 256 {
                return Err("devcons: bad arg to swap write");
            }
            if buf.starts_with(b"start") {
                if let Some(hooks) = swap_hooks() {
                    (hooks.kick_pager)();
                } else {
                    let _ = crate::pageout::start_pager();
                }
                return Ok(buf.len() as u64);
            }
            if buf.starts_with(b"detach") {
                if !iseve()? {
                    return Err("devcons: swap detach requires the hostowner");
                }
                if let Some(hooks) = swap_hooks() {
                    (hooks.detach)()?;
                }
                return Ok(buf.len() as u64);
            }
            if !iseve()? {
                return Err("devcons: swap attach requires the hostowner");
            }
            let Some(fd) = parse_decimal_fd(buf) else {
                return Err("devcons: bad arg to swap write");
            };
            if let Some(hooks) = swap_hooks() {
                (hooks.attach_fd)(fd)?;
                Ok(buf.len() as u64)
            } else {
                Err(crate::swap::NO_BLOCK_DEVICE_MSG)
            }
        }
        // The system name (the donor conswrite Qsysname, devcons.c:1113):
        // `n <= 0 || n >= sizeof buf` is its Ebadarg (the buffer is 256
        // bytes); the name is the write's bytes to their first NUL — a
        // trailing newline its last byte replaces — and it replaces what
        // was stored.
        QID_SYSNAME => {
            if buf.is_empty() || buf.len() >= 256 {
                return Err("devcons: bad arg to sysname write");
            }
            let mut end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if end == buf.len() && buf[end - 1] == b'\n' {
                end -= 1;
            }
            let node = LockNode::new();
            let mut stored = SYSNAME.lock(&node);
            stored.clear();
            stored.extend_from_slice(&buf[..end]);
            Ok(buf.len() as u64)
        }
        QID_REBOOT => {
            if !iseve()? {
                return Err("devcons: reboot requires the hostowner");
            }
            let hook = {
                let node = LockNode::new();
                *REBOOT_HOOK.lock(&node)
            };
            let Some(hook) = hook else {
                return Err("devcons: reboot not supported on this platform");
            };
            hook()?;
            Ok(buf.len() as u64)
        }
        _ => Err("devcons: write of a directory"),
    }
}

// ---------------------------------------------------------------------------
// The console INPUT path — the userland-read half of
// devcons (earlier binaries only wrote; this is the interactive
// half).  Semantics ported from 9k's devcons.c consread Qcons arm +
// conswrite Qconsctl arm ("port
// the semantics, not the letter"):
//
//   * Cooked mode (the default): bytes accumulate into a line; 0x08
//     erases the last byte, 0x15 (^U) kills the line, '\r' is accepted as
//     Enter (the wire's CRLF cooking means either arrives — the donor's
//     kbdcr2nl converts at IRQ time; the conversion rides the assembly
//     here instead, same effect), and a completed line INCLUDES its
//     trailing '\n' (Plan 9 cooked reads return whole lines).  0x04 (^D)
//     ends the line WITHOUT being buffered (the donor's send-without-append
//     arm); on an EMPTY line it completes a zero-length line, which reads
//     as a 0-length read — the EOF that lets rc exit on ^D at a fresh
//     prompt (the donor's qwrite(lineq, kbd.line, 0)).
//     PREAD on /dev/cons blocks until a complete line is available.
//   * DEL (0x7f) is NEVER buffered: it discards the in-assembly partial
//     line and posts the "interrupt" note to the console's FOREGROUND
//     GROUP (below), then the reading syscall fails -1/"interrupted"
//     (the donor's qread-under-a-note behavior — rc's Eintr path
//     discards its parse state and re-prompts).
//   * Raw mode (consctl "rawon"): bytes return unprocessed — no editing,
//     no DEL interception; a read returns what is queued, blocking only
//     while empty.  "rawoff" switches back.  "rawon" completes a pending
//     partial cooked line first (the donor's ch=0 flush marker).
//
// The foreground-group SCOPING: the
// donor's DEL post targets a note group via /proc/notepg machinery r9
// does not grow this era.  The note posts to the
// note GROUPS of the proc(s) reading the console — the blocked waiters
// plus the current reader (the procs conversing with the console right
// now).  r9 grows real per-proc note-group ids for this (Proc
// noteid + RFNOTEG's real semantics), so init's rfork(RFNOTEG)'d shell
// children are interrupted WITHOUT init itself getting the note — the
// donor's pgrpnote shape over the readers' groups.
//
// Documented deltas from the letter of devcons.c: (a) input ECHO fires
// at DRAIN time in the reader's syscall context: the cooked processing
// loop collects
// echo bytes into a bounded Vec (ECHO_CAP, drop-excess) and
// calls the arch's echo hook AFTER the INPUT lock drops (the
// INPUT→Console non-nesting rule; debug_dump_input's precedent).  A
// blocked reader's keystrokes echo ≤ one tick later (the tick's
// cons_input_wake readies it); with no blocked reader, typed-ahead bytes
// sit in the PL011 ring un-echoed until the next read — the terminal-era
// IRQ echo stays out of scope.  Raw mode never echoes; DEL/^U/^D stay
// silent; BACKSPACE echoes the BS-SP-BS triple only when it actually
// pops; CR/LF line completers echo CRLF.  (b) Ctrl-P/debugger entry
// stays deferred (pl011.rs); (c) the donor's multi-queue
// kbdqs merge is single-console here.
//
// LOCKING (the syscall.rs header rule, extended): the INPUT queue lock
// is taken ONLY from syscall/trap context — IRQ context NEVER takes it.
// The PL011 RX IRQ handler pushes bytes into its lock-free ring
// (pl011.rs rx_irq_cons_buffer, unchanged); the ring→queue DRAIN happens
// here, in the reader's own syscall context.  A blocked reader is readied
// by the TICK (timer.rs's cons_rx_pending check → proc::cons_input_wake)
// — the tick's PROC_TABLE take from trap context is the reschedule()
// precedent; the reader then resumes, drains, and processes in ITS OWN
// syscall context.  The 2-CPU lost-wakeup discipline (SMP-03, D-22):
// `crate::smp::prepare_block()` runs under the INPUT lock BEFORE the pid
// enters `waiters`, clearing the current proc's `wake_pending`; a tick or
// DEL wake from the other CPU landing any time after the insertion sets
// the flag, and the arch `block()` consumes it instead of parking.
//
// DoS bound: the input queue is bounded at 4 KiB; on overrun the
// OLDEST bytes are dropped with a one-line console warning — the IRQ
// handler never blocks and never grows unbounded (its ring is the fixed
// 256-byte PL011-side one; this queue is the syscall-side aggregate).
// ---------------------------------------------------------------------------

/// The console input queue bound.
const INPUT_CAP: usize = 4096;
/// The cooked line-assembly bound (the donor's `char line[1024]`).
const LINE_CAP: usize = 1024;
/// The per-drain echo buffer's bound — at most
/// INPUT_CAP drained bytes, each echoed verbatim (≤ INPUT_CAP), plus a
/// BS-SP-BS triple per erase (≤ 3*LINE_CAP pops) plus a CRLF pair per
/// completer (≤ the drained count, under the 2*INPUT_CAP arm).  Excess
/// is DROPPED, never grown unbounded — the input queue's overrun
/// discipline's twin.
const ECHO_CAP: usize = 2 * INPUT_CAP + 3 * LINE_CAP;

/// Append to the bounded echo buffer (drop-excess — ECHO_CAP).
fn echo_push(echo: &mut alloc::vec::Vec<u8>, bytes: &[u8]) {
    let room = ECHO_CAP.saturating_sub(echo.len());
    let n = bytes.len().min(room);
    echo.extend_from_slice(&bytes[..n]);
}

/// The console input state (syscall/trap context only — the locking rule
/// above).  `input` is the unprocessed byte queue (the donor's kbdq),
/// `line` the in-assembly partial (the donor's kbd.line), `lines` the
/// completed-lines queue (the donor's lineq); `waiters` are the pids
/// blocked in a cons read (the DEL target set's base).  `pending_eof`
/// counts zero-length completed lines — ^D on an EMPTY in-assembly line:
/// the donor's qwrite(lineq, kbd.line, 0) queues a zero-length
/// block whose qread returns 0 (the EOF that lets rc exit on ^D at a
/// fresh prompt); a flat byte queue cannot represent it.  Consumed only
/// when `lines` is empty, preserving the donor's block order (bytes
/// queued before the ^D read first).
struct ConsInput {
    input: alloc::collections::VecDeque<u8>,
    line: alloc::vec::Vec<u8>,
    lines: alloc::collections::VecDeque<u8>,
    pending_eof: usize,
    raw: bool,
    waiters: alloc::vec::Vec<u64>,
    overruns: usize,
}

impl ConsInput {
    const fn new() -> ConsInput {
        ConsInput {
            input: alloc::collections::VecDeque::new(),
            line: alloc::vec::Vec::new(),
            lines: alloc::collections::VecDeque::new(),
            pending_eof: 0,
            raw: false,
            waiters: alloc::vec::Vec::new(),
            overruns: 0,
        }
    }
}

static INPUT: Lock<ConsInput> = Lock::new("consin", ConsInput::new());

/// gatedbg: dump the cons input state to
/// the wire (the wedge autopsy — called from the scheduler's idle-arm
/// tripwire).  INPUT-brief; println takes Console afterwards (INPUT →
/// Console is not a nested hold: the lock drops before the print).
pub fn debug_dump_input() {
    let node = LockNode::new();
    let (waiters, input_len, line_len, lines_len, pending_eof, raw) = {
        let inq = INPUT.lock(&node);
        (
            inq.waiters.clone(),
            inq.input.len(),
            inq.line.len(),
            inq.lines.len(),
            inq.pending_eof,
            inq.raw,
        )
    };
    crate::println!(
        "wedgedbg: cons input waiters={:?} input={} line={} lines={} pending_eof={} raw={}",
        waiters,
        input_len,
        line_len,
        lines_len,
        pending_eof,
        raw
    );
}

/// The arch-side hooks the read path rides (the devproc.rs
/// set_post_hook idiom — port cannot see the proc table or the PL011
/// ring): registered once before the first exec (main.rs, dev_exec).
/// `current` names the calling proc (the reader/waiter identity);
/// `drain_rx` drains the PL011 RX ring into the buffer (the lock-free
/// ring read, invoked only from this module's syscall-context sections);
/// `block` parks the caller mid-syscall until the tick wakes it
/// (arch: proc::cons_block_current); `post_group` posts a note to the
/// note GROUPS of the given reader pids (arch: the pgrpnote port);
/// `echo` writes the cooked-mode echo bytes to the wire (arch: the
/// device-write path — devcons::write_bytes, the syscall-context
/// Console-lock precedent); `freeze_pending` reports a migration freeze
/// that unwound the blocked reader so the syscall restarts at the EL0
/// boundary.  The echo hook keeps the
/// port arch-blind (the post_group idiom).
#[derive(Clone, Copy)]
pub struct ConsHooks {
    pub current: fn() -> u64,
    pub drain_rx: fn(&mut [u8]) -> usize,
    pub block: fn(),
    pub post_group: fn(&[u64], &[u8]),
    pub echo: fn(&[u8]),
    pub freeze_pending: fn() -> bool,
}

static CONS_HOOKS: Lock<Option<ConsHooks>> = Lock::new("conshooks", None);

/// Register the arch-side read-path hooks.  Called once during boot
/// before any user process exists; a second registration is a boot bug.
pub fn set_cons_hooks(hooks: ConsHooks) {
    let node = LockNode::new();
    let mut guard = CONS_HOOKS.lock(&node);
    assert!(guard.is_none(), "devcons: cons hooks registered twice");
    *guard = Some(hooks);
}

fn cons_hooks() -> crate::Result<ConsHooks> {
    let node = LockNode::new();
    CONS_HOOKS.lock(&node).ok_or("devcons: cons read path not initialized (no hooks)")
}

pub fn block_current() {
    if let Ok(hooks) = cons_hooks() {
        (hooks.block)();
    }
}

/// The cooked-mode special bytes (the donor's switch; BACKSPACE/DELETE/
/// CTLU/CTLD constants live at the top of this file).
const CR: u8 = b'\r';
const LF: u8 = b'\n';

/// The /dev/cons read: cooked line discipline + raw mode +
/// blocking.  The waiters registration is held from the first block until
/// the read returns, so a DEL processed after a wake still targets this
/// reader's group (the waiters ∪ {current} set is computed at DEL time).
fn cons_read(buf: &mut [u8]) -> crate::Result<u64> {
    let hooks = cons_hooks()?;
    let pid = (hooks.current)();
    let node = LockNode::new();
    let mut registered = false;
    loop {
        if (hooks.freeze_pending)() {
            if registered {
                let mut inq = INPUT.lock(&node);
                inq.waiters.retain(|p| *p != pid);
            }
            return Err("interrupted");
        }
        let mut dropped = 0usize;
        let mut interrupted = false;
        let mut readers: alloc::vec::Vec<u64> = alloc::vec::Vec::new();
        // The cooked-mode echo bytes for THIS drain
        // (bounded, ECHO_CAP) — assembled under the INPUT lock, emitted
        // AFTER it drops (the INPUT→Console non-nesting rule;
        // debug_dump_input's drop-then-print precedent).
        let mut echo: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        let ready: Option<u64> = {
            let mut inq = INPUT.lock(&node);
            // 1. Drain the RX ring into the bounded input queue
            //    (drop-oldest on overrun, counted + warned once below).
            let mut tmp = [0u8; 256];
            loop {
                let n = (hooks.drain_rx)(&mut tmp);
                if n == 0 {
                    break;
                }
                let room = INPUT_CAP.saturating_sub(inq.input.len());
                if n > room {
                    let d = n - room;
                    inq.input.drain(..d);
                    inq.overruns += d;
                    dropped += d;
                }
                inq.input.extend(&tmp[..n]);
                if n < tmp.len() {
                    break; // the ring is drained
                }
            }
            // 2. Process per mode.  Raw: bytes return unprocessed (no
            //    editing, no DEL interception) — return what is queued.
            //    Cooked: assemble lines with erase/kill editing; DEL is
            //    never buffered — it discards the partial line and posts
            //    the interrupt note.
            if inq.raw {
                // Raw mode echoes NOTHING (the window-system era owns the
                // display; a typed byte is never re-written here).
                if !inq.input.is_empty() {
                    let n = inq.input.len().min(buf.len());
                    for slot in buf[..n].iter_mut() {
                        *slot = inq.input.pop_front().unwrap_or(0);
                    }
                    Some(n as u64)
                } else {
                    None
                }
            } else {
                while let Some(b) = inq.input.pop_front() {
                    match b {
                        DELETE => {
                            // The interrupt path stays SILENT on the wire
                            // (no retro-erasure of the discarded partial).
                            inq.line.clear();
                            interrupted = true;
                        }
                        BACKSPACE => {
                            // Echo the erasure ONLY when it actually pops
                            // a byte (the BS-SP-BS triple — putb's shape);
                            // a stray BS on an empty line is silent.
                            if inq.line.pop().is_some() {
                                echo_push(&mut echo, &[BACKSPACE, b' ', BACKSPACE]);
                            }
                        }
                        CTLU => {
                            // Kill-line stays silent (the donor echoes
                            // nothing for ^U).
                            inq.line.clear();
                        }
                        CR | LF | CTLD => {
                            // CR→LF (the donor kbdcr2nl's !raw arm); the
                            // completed line INCLUDES the newline; ^D
                            // ends the line without being buffered.  The
                            // line completers echo CRLF (the terminal
                            // must advance — write_bytes is byte-exact,
                            // so both bytes ride); ^D (the silent EOF)
                            // echoes NOTHING.
                            if b != CTLD {
                                inq.line.push(LF);
                                echo_push(&mut echo, &[CR, LF]);
                            }
                            let line = core::mem::take(&mut inq.line);
                            if line.is_empty() && b == CTLD {
                                // ^D on an EMPTY line still
                                // completes a (zero-length) line — the
                                // donor's qwrite(lineq, kbd.line, 0) —
                                // whose read returns 0: the EOF that lets
                                // rc exit on ^D at a fresh prompt.
                                inq.pending_eof += 1;
                            } else {
                                inq.lines.extend(line);
                            }
                        }
                        _ => {
                            // A regular byte echoes VERBATIM — but only
                            // when it actually lands on the line (a
                            // byte dropped at LINE_CAP never echoes).
                            if inq.line.len() < LINE_CAP {
                                inq.line.push(b);
                                echo_push(&mut echo, &[b]);
                            }
                        }
                    }
                }
                if interrupted {
                    // The DEL target set: the blocked cons readers plus
                    // this reader (the console's foreground group this
                    // era), dedup'd — the arch side posts to their note
                    // GROUPS.
                    for p in inq.waiters.iter().chain(core::iter::once(&pid)) {
                        if !readers.contains(p) {
                            readers.push(*p);
                        }
                    }
                    None
                } else if !inq.lines.is_empty() {
                    let n = inq.lines.len().min(buf.len());
                    for slot in buf[..n].iter_mut() {
                        *slot = inq.lines.pop_front().unwrap_or(0);
                    }
                    Some(n as u64)
                } else if inq.pending_eof > 0 {
                    // A queued zero-length line (^D on empty)
                    // reads as EOF once — only once `lines` has drained
                    // (the donor's block order).
                    inq.pending_eof -= 1;
                    Some(0)
                } else {
                    None
                }
            }
        };
        // Emit the drain's echo AFTER the INPUT lock
        // dropped (NEVER under it — INPUT→Console non-nesting; the
        // write_bytes path takes the Console lock).  Echo fires at drain
        // time in the reader's syscall context — ≤ one tick after the
        // keystroke when a reader is blocked (the tick's cons_input_wake
        // readies it); with NO blocked reader, typed-ahead bytes sit in
        // the PL011 ring un-echoed until the next read (the terminal-era
        // IRQ echo stays out of scope).
        if !echo.is_empty() {
            (hooks.echo)(&echo);
        }
        if dropped > 0 {
            // The overrun's one-line warning (post-lock: Console is a
            // separate MCS lock; nothing nests Console → INPUT).
            crate::println!("devcons: console input overrun — dropped {dropped} oldest bytes");
        }
        if interrupted {
            (hooks.post_group)(&readers, b"interrupt");
            if registered {
                let mut inq = INPUT.lock(&node);
                inq.waiters.retain(|p| *p != pid);
            }
            return Err("interrupted");
        }
        if let Some(n) = ready {
            if registered {
                let mut inq = INPUT.lock(&node);
                inq.waiters.retain(|p| *p != pid);
            }
            return Ok(n);
        }
        // 3. Nothing to return — register as a waiter and block until
        //    the tick readies us (input pending).  SMP-03 (D-22):
        //    prepare_block clears wake_pending under the INPUT lock
        //    BEFORE the pid enters waiters, so a concurrent tick/DEL
        //    wake after the insertion is consumed by the arch block()
        //    instead of being lost (the LOCKING rule above).
        {
            let mut inq = INPUT.lock(&node);
            crate::smp::prepare_block();
            if !inq.waiters.contains(&pid) {
                inq.waiters.push(pid);
            }
            registered = true;
        }
        (hooks.block)();
    }
}

// ---------------------------------------------------------------------------
// `random` and `urandom` share a ChaCha20 generator with a 64-bit counter
// and zero nonce. Register entropy hooks before the first draw: without
// them initialization is deterministic. Later reads mix available jitter
// but do not repeat the initial seed callback.
// ---------------------------------------------------------------------------

/// The ChaCha20 state constants — "expand 32-byte k" (RFC 8439 §2.3).
const CHACHA20_CONST: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

/// The ChaCha20 quarter-round (RFC 8439 §2.1): add-xor-rotate on the
/// four named state words.
fn quarter_round(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

/// The ChaCha20 block function (RFC 8439 §2.3): constants ‖ key ‖
/// counter64 ‖ nonce64(=0), 20 rounds (10 double rounds: columns then
/// diagonals), then the feed-forward add of the input state.  Counter
/// mode over a 64-bit counter — the plan's "32-byte key + 8-byte
/// counter" shape.
fn chacha20_block(key: &[u32; 8], counter: u64, out: &mut [u32; 16]) {
    let mut w = [0u32; 16];
    w[0..4].copy_from_slice(&CHACHA20_CONST);
    w[4..12].copy_from_slice(key);
    w[12] = counter as u32;
    w[13] = (counter >> 32) as u32;
    // w[14..16] = nonce = 0 (fixed this era — the key+counter pair is
    // never reused, which is what the nonce exists to protect).
    let orig = w;
    for _ in 0..10 {
        quarter_round(&mut w, 0, 4, 8, 12);
        quarter_round(&mut w, 1, 5, 9, 13);
        quarter_round(&mut w, 2, 6, 10, 14);
        quarter_round(&mut w, 3, 7, 11, 15);
        quarter_round(&mut w, 0, 5, 10, 15);
        quarter_round(&mut w, 1, 6, 11, 12);
        quarter_round(&mut w, 2, 7, 8, 13);
        quarter_round(&mut w, 3, 4, 9, 14);
    }
    for i in 0..16 {
        out[i] = w[i].wrapping_add(orig[i]);
    }
}

/// The DRBG state: the 32-byte key (as 8 little-endian words), the
/// 64-bit block counter, and the seeded latch.
struct Drbg {
    key: [u32; 8],
    counter: u64,
    seeded: bool,
}

impl Drbg {
    const fn new() -> Drbg {
        Drbg { key: [0; 8], counter: 0, seeded: false }
    }
}

/// The DRBG cell.  Syscall context only (the file read path); the mcslock
/// static-publish idiom.  Lock order: DRBG → Console is the one-way order
/// (the seeded-marker print happens under the DRBG guard; no path takes
/// DRBG while holding Console — the console write/print paths never touch
/// the DRBG).
static DRBG: Lock<Drbg> = Lock::new("randomdrbg", Drbg::new());

/// The arch-side entropy hooks — the dependency-inversion idiom (port
/// cannot read the DTB or the aarch64 generic-timer registers).
/// Registered once at boot before the first exec (main.rs); a second
/// registration is a boot bug.
#[derive(Clone, Copy)]
pub struct RandomHooks {
    /// Copy the DTB's /chosen/rng-seed property bytes into `buf`,
    /// returning the byte count (0 when the property is absent — the
    /// CNTFRQ/ticks mixing then carries the whole seed, the plan's
    /// documented fallback).
    pub rng_seed: fn(&mut [u8]) -> usize,
    /// A jitter sample: CNTFRQ ^ CNTPCT ^ the 1 ms tick count (the
    /// plan's "CNTFRQ + tick jitter"; CNTPCT is the term that varies
    /// between back-to-back reads within one tick).
    pub jitter: fn() -> u64,
}

static RANDOM_HOOKS: Lock<Option<RandomHooks>> = Lock::new("randomhooks", None);

/// Register the arch-side entropy hooks.  A second registration is a
/// boot bug.
pub fn set_random_hooks(hooks: RandomHooks) {
    let node = LockNode::new();
    let mut guard = RANDOM_HOOKS.lock(&node);
    assert!(guard.is_none(), "devcons: random hooks registered twice");
    *guard = Some(hooks);
}

/// The once-at-seed marker guard (the ATTACH_PRINTED idiom in devip.rs):
/// `devcons: random seeded` prints exactly once, at the first read's
/// seed.
static RANDOM_SEEDED_PRINTED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Mix one jitter sample-pair into the key (two samples, decorrelated
/// across different key words with a rotate — CNTPCT advances between
/// the two hook calls).
fn drbg_mix_jitter(drbg: &mut Drbg, hooks: &RandomHooks) {
    let j = (hooks.jitter)();
    drbg.key[0] ^= j as u32;
    drbg.key[1] ^= (j >> 32) as u32;
    let j2 = (hooks.jitter)();
    drbg.key[2] ^= (j2 as u32).rotate_left(11);
    drbg.key[3] ^= ((j2 >> 32) as u32).rotate_left(11);
}

/// Seed the DRBG: fold the DTB rng-seed bytes into the key
/// (add-and-rotate, little-endian byte order, wrapping across the 8
/// words), mix the boot jitter, then compress with the block function
/// itself (key ← lo(E(key,0)) + hi(E(key,0)) — the one-way fold that
/// keeps the raw seed bytes unrecoverable from the later keystream).
fn drbg_seed(drbg: &mut Drbg, hooks: &RandomHooks) {
    let mut seed_bytes = [0u8; 64];
    let n = (hooks.rng_seed)(&mut seed_bytes).min(seed_bytes.len());
    for (i, &b) in seed_bytes[..n].iter().enumerate() {
        let w = (i / 4) % 8;
        let shift = (i % 4) * 8;
        drbg.key[w] = drbg.key[w].wrapping_add((b as u32) << shift).rotate_left(7);
    }
    drbg_mix_jitter(drbg, hooks);
    let mut out = [0u32; 16];
    chacha20_block(&drbg.key, 0, &mut out);
    for i in 0..8 {
        drbg.key[i] = out[i].wrapping_add(out[i + 8]);
    }
    drbg.counter = 1;
    drbg.seeded = true;
}

/// The boot-stable 32-byte platform seed, cached at first read.
static PLATFORM_SEED: Lock<Option<[u8; 32]>> = Lock::new("platformseed", None);

/// The 32-byte platform seed: derived once per boot from the registered
/// boot entropy hook (`rng_seed`).  On aarch64 under QEMU that hook reads
/// the DTB's `/chosen/rng-seed` (QEMU's host entropy); on x86_64 it draws
/// RDSEED/RDRAND (hardware) or the TSC jitter fold under TCG.  The
/// virtio-rng device and SMBIOS providers named by D-20 are arch-side
/// feeds wired through this same hook.
pub fn platform_seed() -> crate::Result<alloc::vec::Vec<u8>> {
    let node = LockNode::new();
    let mut cached = PLATFORM_SEED.lock(&node);
    if let Some(seed) = *cached {
        return Ok(seed.to_vec());
    }
    let hooks = *RANDOM_HOOKS.lock(&node);
    let Some(hooks) = hooks else {
        return Err("devcons: platformseed has no entropy source");
    };
    let mut seed = [0u8; 32];
    let _ = (hooks.rng_seed)(&mut seed);
    if seed.iter().all(|byte| *byte == 0) {
        return Err("devcons: platformseed entropy source returned no bytes");
    }
    *cached = Some(seed);
    Ok(seed.to_vec())
}

/// Draw a kernel seed from the same generator as the two device files.
pub fn random_u64() -> u64 {
    let mut b = [0u8; 8];
    random_read(&mut b);
    u64::from_le_bytes(b)
}

/// Initialize once, mix available jitter and advance the counter per block.
fn random_read(buf: &mut [u8]) -> u64 {
    let hooks = {
        let node = LockNode::new();
        *RANDOM_HOOKS.lock(&node)
    };
    let node = LockNode::new();
    let mut drbg = DRBG.lock(&node);
    if !drbg.seeded {
        match hooks {
            Some(h) => {
                drbg_seed(&mut drbg, &h);
                // The seeded marker (D-17's gate-visible proof) — once,
                // under the DRBG guard; DRBG → Console is the one-way
                // lock order (the INPUT → Console precedent).
                if !RANDOM_SEEDED_PRINTED.swap(true, core::sync::atomic::Ordering::Relaxed) {
                    crate::println!("devcons: random seeded");
                }
            }
            None => {
                // No hooks: keep the initial key and start at block one.
                drbg.counter = 1;
                drbg.seeded = true;
            }
        }
    }
    if let Some(h) = hooks {
        drbg_mix_jitter(&mut drbg, &h);
    }
    let mut written = 0usize;
    let mut block = [0u32; 16];
    while written < buf.len() {
        chacha20_block(&drbg.key, drbg.counter, &mut block);
        drbg.counter = drbg.counter.wrapping_add(1);
        for &w in &block {
            for &b in &w.to_le_bytes() {
                if written < buf.len() {
                    buf[written] = b;
                    written += 1;
                }
            }
        }
    }
    written as u64
}

// ---------------------------------------------------------------------------
// The per-process user tests keep the stub-hook statics here
// (devcons owns the user hooks), registered ONCE per process — the
// devip_tests Once idiom — so every later pin home (devcap_tests) shares
// the ONE registration.  Group-dependent pins serialize on the seam
// lock and swap the stub's served user per test.
// ---------------------------------------------------------------------------
#[cfg(test)]
pub(crate) mod tests {
    use std::sync::{Mutex, Once};

    use super::{QTDIR, QTFILE};
    use crate::dat::{Chan, Qid};

    static SEAM_LOCK: Mutex<()> = Mutex::new(());
    static TEST_USER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    fn stub_current_user() -> alloc::vec::Vec<u8> {
        TEST_USER.lock().unwrap().clone()
    }

    fn stub_set_user(user: alloc::vec::Vec<u8>) {
        *TEST_USER.lock().unwrap() = user;
    }

    /// Install the stub user hooks ONCE (the whole test binary shares
    /// them — the set_user_hooks assert-once would fire on a second).
    pub(crate) fn install_user_hooks_once() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            super::set_pid_hook(|| 42);
            super::set_user_hooks(super::UserHooks {
                current: stub_current_user,
                set: stub_set_user,
            })
        });
    }

    /// Swap the stub's served user (callers hold the seam guard).
    pub(crate) fn set_stub_user(user: &[u8]) {
        *TEST_USER.lock().unwrap() = user.to_vec();
    }

    /// Reset the HOSTOWNER static to the empty default (the eve base
    /// reverts to the seeded glenda; /dev/hostowner reads EOF again).
    /// Callers hold the seam guard.
    pub(crate) fn clear_stub_hostowner() {
        let node = crate::mcslock::LockNode::new();
        super::HOSTOWNER.lock(&node).clear();
    }

    /// The seam guard: poison-immune (a RED assertion under the lock
    /// must not cascade into the sibling pins).
    pub(crate) fn seam_guard() -> std::sync::MutexGuard<'static, ()> {
        SEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A resolved, unopened #c/user chan (the walk shape namec mints).
    fn user_chan() -> Chan {
        Chan::new(
            crate::dat::DEV_CONS,
            Qid { path: crate::devcons::QID_USER, vers: 0, typ: QTFILE },
            0,
        )
    }

    /// A resolved, unopened #c/hostowner chan (the write-gate pins'
    /// subject — the same walk shape).
    fn hostowner_chan() -> Chan {
        Chan::new(
            crate::dat::DEV_CONS,
            Qid { path: crate::devcons::QID_HOSTOWNER, vers: 0, typ: QTFILE },
            0,
        )
    }

    /// A resolved #c/root dir chan (for the listing pin).
    fn root_chan() -> Chan {
        Chan::new(crate::dat::DEV_CONS, Qid { path: 0, vers: 0, typ: QTDIR }, 0)
    }

    /// The tests that touch the kernel's one table of per-cpu counts, one
    /// at a time: a test's deltas are its own only while no other test
    /// raises a count or resets the table.  The lock lives in `smp` so the
    /// SMP-14 accounting tests there take the same one.
    fn lock_counts() -> std::sync::MutexGuard<'static, ()> {
        crate::smp::CPU_COUNTS_TESTS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Parse the three counters out of `#c/swap`'s `evictor:` line.
    fn sysstat_counters(text: &str) -> (u64, u64, u64) {
        let (mut text_n, mut data_n, mut pinned_n) = (0, 0, 0);
        for word in text.split_whitespace() {
            if let Some(v) = word.strip_prefix("dropped_text=") {
                text_n = v.parse().expect("dropped_text is a number");
            } else if let Some(v) = word.strip_prefix("dropped_data=") {
                data_n = v.parse().expect("dropped_data is a number");
            } else if let Some(v) = word.strip_prefix("pinned_skipped=") {
                pinned_n = v.parse().expect("pinned_skipped is a number");
            }
        }
        (text_n, data_n, pinned_n)
    }

    /// `#c/sysstat` is Plan 9's whole (cons(3)): one line per processor
    /// and nothing else, so a line count is the processor count; each
    /// line ten numbers in fixed-width fields, the first the processor's
    /// index, the rest that processor's own counts.
    #[test]
    fn sysstat_holds_one_line_per_processor_and_nothing_else() {
        let _alone = lock_counts();
        use crate::smp::{CpuEvent, count, cpu_counts, test_hooks};
        // Three processors, and counts of their own (deltas: the counts
        // are the kernel's one table).
        test_hooks::set_online_mask(0b111);
        let events = [
            (1, CpuEvent::Syscall),
            (2, CpuEvent::Syscall),
            (2, CpuEvent::Syscall),
            (2, CpuEvent::Interrupt),
        ];
        let before: Vec<_> =
            (0..3).map(|id| cpu_counts(id).expect("the processor's counts")).collect();
        for (cpu, event) in events {
            test_hooks::set_cpu_id(cpu);
            count(event);
        }
        test_hooks::set_cpu_id(0);

        let content = super::sysstat_content();
        let text = core::str::from_utf8(&content).expect("ASCII sysstat");
        let mut lines = text.lines();
        for id in 0..3u64 {
            let line = lines.next().expect("a line per processor");
            assert_eq!(
                line.len(),
                10 * super::NUMSIZE,
                "ten fields of {}: {line:?}",
                super::NUMSIZE
            );
            let numbers: Vec<u64> = line
                .split(' ')
                .filter(|field| !field.is_empty())
                .map(|field| field.parse().expect("a number"))
                .collect();
            assert_eq!(numbers.len(), 10, "ten numbers: {line:?}");
            assert_eq!(numbers[0], id, "the first is the processor's index");
            let after = cpu_counts(id as usize).expect("the processor's counts");
            let before = before[id as usize];
            assert_eq!(numbers[1], after.context_switches - before.context_switches);
            assert_eq!(numbers[2], after.interrupts - before.interrupts);
            assert_eq!(numbers[3], after.syscalls - before.syscalls);
            assert_eq!(numbers[4], after.page_faults - before.page_faults);
            assert_eq!(numbers[6], after.tlb_purges - before.tlb_purges);
        }
        assert!(lines.next().is_none(), "nothing else: {text:?}");
        assert_eq!(text.lines().count(), 3, "a line count is the processor count");
        assert!(text.ends_with('\n'));
        assert_eq!(super::sysstat_len(), content.len() as u64, "the length is the content's");
        assert_eq!(cpu_counts(0).map(|c| c.syscalls), Some(before[0].syscalls));
        assert_eq!(
            cpu_counts(1).map(|c| c.syscalls),
            Some(before[1].syscalls + 1),
            "a count lands on the cpu it happened on"
        );
    }

    /// SMP-14: one line per online processor, ten 12-wide fields each —
    /// 120 bytes plus the newline, 121 a line, for 1, 2, 4 and 8 cpus.
    #[test]
    fn sysstat_lines_are_121_bytes_for_one_two_four_and_eight_cpus() {
        let _alone = lock_counts();
        use crate::smp::test_hooks;
        for n in [1usize, 2, 4, 8] {
            test_hooks::set_online_mask((1u64 << n) - 1);
            let content = super::sysstat_content();
            assert_eq!(content.len(), n * 121, "{n} cpus: {} lines of 121", content.len() / 121);
            assert_eq!(content.iter().filter(|&&b| b == b'\n').count(), n);
            assert!(content.ends_with(b"\n"));
            let text = core::str::from_utf8(&content).expect("ASCII sysstat");
            for (id, line) in text.lines().enumerate() {
                assert_eq!(line.len(), 120, "ten fields of {}: {line:?}", super::NUMSIZE);
                let numbers: alloc::vec::Vec<u64> =
                    line.split(' ').filter(|f| !f.is_empty()).map(|f| f.parse().expect("a number")).collect();
                assert_eq!(numbers.len(), 10, "ten numbers: {line:?}");
                assert_eq!(numbers[0], id as u64, "the first is the processor's index");
            }
        }
    }

    /// SMP-14: a write zeroes every counted column (1..9) on every
    /// processor; the first field stays the processor's index.
    #[test]
    fn a_write_zeroes_all_ten_columns_of_every_processor() {
        let _alone = lock_counts();
        use crate::smp::{CpuEvent, count, test_hooks};
        test_hooks::set_online_mask(0b1111);
        for cpu in 0..4usize {
            test_hooks::set_cpu_id(cpu);
            test_hooks::set_cycles(1_000 + cpu as u64 * 10_000);
            crate::smp::account_tick(2);
            for event in [
                CpuEvent::ContextSwitch,
                CpuEvent::Interrupt,
                CpuEvent::Syscall,
                CpuEvent::PageFault,
                CpuEvent::TlbPurge,
            ] {
                count(event);
            }
            crate::smp::enter_irq();
            test_hooks::advance_cycles(100);
            crate::smp::exit_irq();
            test_hooks::advance_cycles(1_000);
            crate::smp::account_tick(2);
        }
        test_hooks::set_cpu_id(0);
        let before = super::sysstat_content();
        assert!(
            before.len() == 4 * 121
                && core::str::from_utf8(&before).expect("ASCII").lines().any(|l| {
                    l.split(' ').filter(|f| !f.is_empty()).skip(1).any(|f| f != "0")
                }),
            "every counted column was raised before the reset"
        );

        let root = root_chan();
        let chan = super::walk(&root, b"sysstat").expect("#c/sysstat exists");
        let mut writer = super::open(&chan, crate::dat::OWRITE).expect("OWRITE on #c/sysstat");
        super::write(&mut writer, b"x").expect("the reset write");

        let after = super::sysstat_content();
        assert_eq!(after.len(), 4 * 121);
        let text = core::str::from_utf8(&after).expect("ASCII sysstat");
        for (id, line) in text.lines().enumerate() {
            let numbers: alloc::vec::Vec<u64> =
                line.split(' ').filter(|f| !f.is_empty()).map(|f| f.parse().expect("a number")).collect();
            assert_eq!(numbers.len(), 10, "ten columns: {line:?}");
            assert_eq!(numbers[0], id as u64, "the index column is not a count");
            assert!(numbers[1..].iter().all(|&v| v == 0), "processor {id} reset to zero: {line:?}");
        }
    }

    /// cons(3): the file is 0666, and writing anything to it resets the
    /// counts on all processors (the donor's write arm).
    #[test]
    fn sysstat_opens_for_writing_and_a_write_resets_the_counts() {
        let _alone = lock_counts();
        use crate::smp::{CpuEvent, count, cpu_counts, test_hooks};
        assert_eq!(
            super::FILES
                .iter()
                .find(|(_, qid, _)| *qid == super::QID_SYSSTAT)
                .map(|(_, _, mode)| *mode),
            Some(0o666),
            "the donor's mode"
        );
        // Two processors, with every count raised once.
        test_hooks::set_online_mask(0b11);
        for (cpu, event) in [
            (0, CpuEvent::ContextSwitch),
            (0, CpuEvent::PageFault),
            (0, CpuEvent::Syscall),
            (0, CpuEvent::Interrupt),
            (0, CpuEvent::TlbPurge),
            (1, CpuEvent::Syscall),
        ] {
            test_hooks::set_cpu_id(cpu);
            count(event);
        }
        test_hooks::set_cpu_id(0);
        assert_eq!(cpu_counts(0).map(|c| c.tlb_purges), Some(1), "a count raised is read");
        let raised = super::sysstat_content();
        assert!(raised.starts_with(
            &alloc::format!("{:>width$} ", 0, width = super::NUMSIZE - 1).into_bytes()
        ));
        let one = alloc::format!("{:>width$} ", 1, width = super::NUMSIZE - 1);
        assert!(
            core::str::from_utf8(&raised).expect("ASCII sysstat").contains(one.as_str()),
            "a count of one is on the wire"
        );

        let root = root_chan();
        let chan = super::walk(&root, b"sysstat").expect("#c/sysstat exists");
        assert!(super::open(&chan, crate::dat::OWRITE).is_ok(), "0666: OWRITE opens");
        assert!(super::open(&chan, crate::dat::ORDWR).is_ok(), "0666: ORDWR opens");
        let mut writer = super::open(&chan, crate::dat::OWRITE).expect("OWRITE on #c/sysstat");
        assert_eq!(
            super::write(&mut writer, b"reset").expect("the write"),
            5,
            "a write answers its count"
        );

        for id in [0usize, 1] {
            assert_eq!(
                cpu_counts(id),
                Some(crate::smp::CpuCounts::default()),
                "processor {id}'s counts are zero"
            );
        }
        let mut reader = super::open(&chan, crate::dat::OREAD).expect("OREAD on #c/sysstat");
        let mut buf = [0u8; 64];
        let n = super::read(&mut reader, &mut buf, 0).expect("read #c/sysstat");
        let line = core::str::from_utf8(&buf[..n as usize]).expect("ASCII sysstat");
        assert!(
            line.starts_with(&alloc::format!("{:>width$} ", 0, width = super::NUMSIZE - 1)),
            "{line:?}"
        );
        assert!(!line.contains(one.as_str()), "no count of one is left: {line:?}");
    }

    /// MEM-07/D-17: `#c/swap`'s last lines are r9's memory counters — the
    /// lock-free evictor counters among them — honouring offsets and EOF;
    /// `#c/sysstat` no longer carries them.
    ///
    /// Install hooks before the first read and hold `stats_test_guard()`
    /// across all three: the file is regenerated even for offset reads.
    #[test]
    fn swap_reports_the_memory_counters() {
        install_swap_hooks_once();
        let _stats = crate::palloc::stats_test_guard();
        let before = crate::palloc::evictor_stats();
        crate::palloc::record_evict_text();
        crate::palloc::record_evict_data();
        crate::palloc::record_pinned_skipped();
        let after = crate::palloc::evictor_stats();
        assert_eq!(after.dropped_text, before.dropped_text + 1);
        assert_eq!(after.dropped_data, before.dropped_data + 1);
        assert_eq!(after.pinned_skipped, before.pinned_skipped + 1);

        // The whole file: it must stay inside what `bigblock` and
        // `swapstress` read it into (1024 bytes).
        let root = root_chan();
        let chan = super::walk(&root, b"swap").expect("#c/swap exists");
        let mut open = super::open(&chan, crate::dat::OREAD).expect("OREAD on #c/swap");
        let mut buf = [0u8; 1024];
        let mut n = 0;
        loop {
            let got =
                super::read(&mut open, &mut buf[n..], (n as u64).into()).expect("read #c/swap");
            if got == 0 {
                break;
            }
            n += got as usize;
            assert!(n < buf.len(), "#c/swap outgrew a 1024-byte reader");
        }
        let text = core::str::from_utf8(&buf[..n]).expect("ASCII swap");
        let mut lines = text.lines();
        assert!(
            lines.by_ref().take(7).all(|line| !line.contains(':')),
            "the donor's seven lines first"
        );
        assert!(lines.next().expect("zram").starts_with("zram: "));
        assert!(lines.next().expect("pager").starts_with("pager: "));
        assert!(lines.next().expect("tier2").starts_with("tier2: used="));
        assert!(lines.next().expect("evictor").starts_with("evictor: dropped_text="));
        assert!(lines.next().expect("palloc.hash").starts_with("palloc.hash: "));
        let last = lines.next().expect("blocks");
        assert!(last.starts_with("blocks free="), "the blocks line is last: {last:?}");
        assert!(lines.next().is_none(), "nothing after the blocks line");
        assert!(text.ends_with('\n'), "the file ends with a newline");
        assert_eq!(
            sysstat_counters(text),
            (after.dropped_text, after.dropped_data, after.pinned_skipped),
            "the file reflects evictor_stats()"
        );
        assert_eq!(super::swap_len(), n as u64, "the length is the content's");

        // Offset discipline: the tail past offset 9.
        let mut chan2 = super::open(&chan, crate::dat::OREAD).expect("second OREAD");
        let mut tail = [0u8; 1024];
        let m = super::read(&mut chan2, &mut tail, 9).expect("offset read");
        assert_eq!(&tail[..m as usize], &text.as_bytes()[9..]);

        // And `#c/sysstat` carries none of it now.
        let chan = super::walk(&root, b"sysstat").expect("#c/sysstat exists");
        let mut open = super::open(&chan, crate::dat::OREAD).expect("OREAD on #c/sysstat");
        let mut sb = [0u8; 1024];
        let n = super::read(&mut open, &mut sb, 0).expect("read #c/sysstat");
        let text = core::str::from_utf8(&sb[..n as usize]).expect("ASCII sysstat");
        assert!(!text.contains("evictor"), "#c/sysstat holds no named line: {text:?}");
        let mut sb = [0u8; 512];
        assert!(super::stat(&chan, &mut sb).is_ok(), "stat works");
    }

    /// The serve pin: /dev/user reads back EXACTLY the current proc's
    /// user bytes with NO trailing newline (the donor's readstr shape —
    /// a newline would poison init's `$user` → `/usr/$user` path), and
    /// the mutation hook is visible to the very next read (the resolver
    /// pair consults ONE source — the isolation pin).
    #[test]
    fn user_serve_is_the_current_users_bytes_no_newline() {
        let _g = seam_guard();
        install_user_hooks_once();
        for name in [&b"glenda"[..], &b"norbert"[..]] {
            set_stub_user(name);
            let mut c = user_chan();
            let mut buf = [0u8; 64];
            let n = super::read(&mut c, &mut buf, 0).expect("user read");
            assert_eq!(&buf[..n as usize], name, "the serve must be the current user verbatim");
            assert_ne!(buf[n as usize - 1], b'\n', "no trailing newline (the readstr rule)");
        }
        // Back to the default seed for any later pin.
        set_stub_user(b"glenda");
    }

    /// The offset discipline carries over the per-proc serve: a partial
    /// read at offset N serves the tail (readstr's second call).
    #[test]
    fn user_serve_honors_offsets() {
        let _g = seam_guard();
        install_user_hooks_once();
        set_stub_user(b"norbert");
        let mut c = user_chan();
        let mut buf = [0u8; 64];
        let n = super::read(&mut c, &mut buf, 4).expect("user read at offset 4");
        assert_eq!(&buf[..n as usize], b"ert", "the tail past offset 4");
        set_stub_user(b"glenda");
    }

    /// The eve pin: default hostowner (empty static → the glenda
    /// default) + the seeded user is eve; a mutated user is NOT; an
    /// explicit #c/hostowner write re-seeds the comparison base (the
    /// donor's hostownerwrite sets eve).
    #[test]
    fn user_eve_gate_default_and_hostowner_write() {
        let _g = seam_guard();
        install_user_hooks_once();
        // Default base: glenda (the static is empty until written; the
        // HOSTOWNER write below re-seeds it, so reset first via the
        // module's own store — the write path's replace semantics).
        set_stub_user(b"glenda");
        {
            let node = crate::mcslock::LockNode::new();
            super::HOSTOWNER.lock(&node).clear();
        }
        assert!(super::iseve().expect("iseve"), "glenda is eve under the default base");
        set_stub_user(b"norbert");
        assert!(!super::iseve().expect("iseve"), "norbert is not eve");
        // The hostowner write re-seeds the base. The WRITE
        // ARM itself is gated (iseve + the donor bound — see the
        // hostowner_write_* pins below); this pin seeds the store
        // directly because it tests the COMPARISON, not the write arm.
        {
            let node = crate::mcslock::LockNode::new();
            let mut stored = super::HOSTOWNER.lock(&node);
            stored.clear();
            stored.extend_from_slice(b"norbert");
        }
        assert!(super::iseve().expect("iseve"), "the mutated user matches the written hostowner");
        // Restore the empty static (byte-identical EOF reads for other pins).
        {
            let node = crate::mcslock::LockNode::new();
            super::HOSTOWNER.lock(&node).clear();
        }
        set_stub_user(b"glenda");
    }

    /// A non-eve writer is refused before
    /// the store is touched — the donor hostownerwrite's iseve->Eperm
    /// arm.  The exploit this kills: a capuse-mutated process writing
    /// its own name to #c/hostowner to re-gain eve and reopen
    /// #¤/caphash.
    #[test]
    fn hostowner_write_refused_for_non_eve() {
        let _g = seam_guard();
        install_user_hooks_once();
        // The base is a written glenda; the stub user is the mutated
        // norbert (capuse's to-field — the exploit chain's writer).
        set_stub_user(b"norbert");
        {
            let node = crate::mcslock::LockNode::new();
            let mut stored = super::HOSTOWNER.lock(&node);
            stored.clear();
            stored.extend_from_slice(b"glenda");
        }
        let err = super::write(&mut hostowner_chan(), b"norbert\n")
            .expect_err("a non-eve hostowner write must refuse");
        assert!(err.contains("requires the hostowner"), "the Eperm-class refusal, got {err:?}");
        // The store is UNCHANGED — the gate fires before any mutation.
        {
            let node = crate::mcslock::LockNode::new();
            let stored = super::HOSTOWNER.lock(&node);
            assert_eq!(stored.as_slice(), b"glenda".as_slice(), "the base is untouched");
        }
        clear_stub_hostowner();
        set_stub_user(b"glenda");
    }

    /// The donor hostownerwrite's Ebadarg
    /// arm — for an EVE writer an empty write and a 128-byte write each
    /// refuse, and the boundary at 127 stores (the donor's
    /// `n <= 0 || n >= sizeof buf` over `char buf[128]`).
    #[test]
    fn hostowner_write_length_bound_refused() {
        let _g = seam_guard();
        install_user_hooks_once();
        set_stub_user(b"glenda");
        {
            let node = crate::mcslock::LockNode::new();
            let mut stored = super::HOSTOWNER.lock(&node);
            stored.clear();
            stored.extend_from_slice(b"glenda");
        }
        for bad in [&b""[..], &[b'x'; 128][..]] {
            let err = super::write(&mut hostowner_chan(), bad)
                .expect_err("an out-of-bound hostowner write must refuse");
            assert!(err.contains("bad arg"), "the Ebadarg-class refusal, got {err:?}");
        }
        // The boundary: 127 bytes is the last legal length, and it stores.
        let long = [b'y'; 127];
        assert_eq!(
            super::write(&mut hostowner_chan(), &long).expect("the 127-byte eve write"),
            127
        );
        {
            let node = crate::mcslock::LockNode::new();
            let stored = super::HOSTOWNER.lock(&node);
            assert_eq!(stored.len(), 127, "the boundary write stored");
            assert!(stored.iter().all(|&b| b == b'y'), "the stored bytes are verbatim");
        }
        clear_stub_hostowner();
        set_stub_user(b"glenda");
    }

    /// The stub arch proc table the rename hook walks: `(pid, user)` rows.
    static TEST_PROCS: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());

    fn stub_rename_user(old: &[u8], new: &[u8]) {
        for (_, user) in TEST_PROCS.lock().unwrap().iter_mut() {
            if user.as_slice() == old {
                *user = new.to_vec();
            }
        }
    }

    fn install_rename_hook_once() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| super::set_rename_user_hook(stub_rename_user));
    }

    /// Harvey's hostownerwrite: an eve writer's write stores (replace
    /// semantics), renames every proc the old hostowner owned (Harvey
    /// `renameuser(eve, buf)`), leaves other users' procs alone, and
    /// renames the writer (`kstrdup(&up->user, buf)`), so the writer is
    /// still eve under the new name.  A non-hostowner's write renames
    /// nothing.
    #[test]
    fn hostowner_write_stores_for_eve_and_renames_its_procs() {
        let _g = seam_guard();
        install_user_hooks_once();
        install_rename_hook_once();
        set_stub_user(b"glenda");
        clear_stub_hostowner(); // the empty static defaults the base to glenda -> eve
        *TEST_PROCS.lock().unwrap() = vec![
            (1, b"glenda".to_vec()),
            (2, b"norbert".to_vec()),
            (3, b"glenda".to_vec()),
            (4, b"glendas".to_vec()),
        ];
        assert_eq!(super::write(&mut hostowner_chan(), b"alice").expect("the eve write"), 5);
        {
            let node = crate::mcslock::LockNode::new();
            let stored = super::HOSTOWNER.lock(&node);
            assert_eq!(stored.as_slice(), b"alice".as_slice(), "replace-store semantics");
        }
        assert_eq!(
            *TEST_PROCS.lock().unwrap(),
            vec![
                (1, b"alice".to_vec()),
                (2, b"norbert".to_vec()),
                (3, b"alice".to_vec()),
                (4, b"glendas".to_vec()),
            ],
            "the old hostowner's procs are renamed, exact matches only"
        );
        assert_eq!(stub_current_user(), b"alice".to_vec(), "the writer is renamed");
        assert!(super::iseve().expect("iseve"), "the renamed writer is still eve");

        set_stub_user(b"norbert");
        let err = super::write(&mut hostowner_chan(), b"norbert").expect_err("not the hostowner");
        assert!(err.contains("requires the hostowner"), "{err:?}");
        assert_eq!(TEST_PROCS.lock().unwrap()[0].1, b"alice".to_vec(), "a refusal renames nothing");
        assert_eq!(stub_current_user(), b"norbert".to_vec());

        TEST_PROCS.lock().unwrap().clear();
        clear_stub_hostowner();
        set_stub_user(b"glenda");
    }

    /// The dir listing's user length follows the current user (the
    /// stat wire's length field — the pid/hostowner precedent).
    #[test]
    fn user_dir_listing_length_tracks_the_user() {
        let _g = seam_guard();
        install_user_hooks_once();
        set_stub_user(b"norbert");
        let mut c = root_chan();
        let mut buf = [0u8; 1024];
        let n = super::read(&mut c, &mut buf, 0).expect("root listing");
        let listing = &buf[..n as usize];
        // The stat record's length field sits at fixed offset 33..41
        // (StatWriter's layout); find the user record by its name
        // string and assert the length is 7 ("norbert").
        let name_at = listing
            .windows(6)
            .position(|w| *w == [4u8, 0, b'u', b's', b'e', b'r'])
            .expect("the listing carries the user name")
            + 2; // the name bytes begin after the u16 length prefix
        let len_bytes: [u8; 8] = listing[name_at - 10..name_at - 2]
            .try_into()
            .expect("the 8 length bytes before the name's length prefix");
        assert_eq!(
            u64::from_le_bytes(len_bytes),
            7,
            "the user record's length is the user byte count"
        );
        set_stub_user(b"glenda");
    }

    // -------------------------------------------------------------------
    // #c/bintime
    // -------------------------------------------------------------------

    /// The stub clock's reading — immutable: the whole test binary shares
    /// it, and no test needs a second one.
    const STUB_CLOCK: super::BinTime = super::BinTime {
        nsec: 1_700_000_000_123_456_789,
        ticks: 0x0102_0304_0506_0708,
        hz: 2_400_000_000,
    };

    fn stub_clock() -> Option<super::BinTime> {
        Some(STUB_CLOCK)
    }

    /// Install the stub clock hook ONCE (set_clock_hook asserts on a
    /// second registration).
    fn install_clock_hook_once() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| super::set_clock_hook(stub_clock));
    }

    /// An opened #c/bintime chan, walked and opened the way namec does.
    fn bintime_chan() -> Chan {
        install_clock_hook_once();
        let root = root_chan();
        let walked = super::walk(&root, b"bintime").expect("#c/bintime exists");
        super::open(&walked, crate::dat::OREAD).expect("OREAD on #c/bintime")
    }

    /// A number of the record, read the way a program on this processor
    /// reads its own integers.
    fn native64(bytes: &[u8]) -> u64 {
        u64::from_ne_bytes(bytes[..8].try_into().expect("eight bytes"))
    }

    /// The record: 24 bytes, three 8-byte numbers in the processor's
    /// native byte order — nanoseconds since the epoch, the clock's ticks,
    /// its frequency — each the hook's.
    #[test]
    fn bintime_is_three_numbers_in_the_native_byte_order() {
        let mut c = bintime_chan();
        let mut buf = [0u8; 64];
        let n = super::read(&mut c, &mut buf, u64::MAX).expect("read #c/bintime");
        assert_eq!(n, 24);
        assert_eq!(native64(&buf[0..8]), STUB_CLOCK.nsec);
        assert_eq!(native64(&buf[8..16]), STUB_CLOCK.ticks);
        assert_eq!(native64(&buf[16..24]), STUB_CLOCK.hz);
        // The byte order itself, as both of r9's processors run it
        // (little-endian) — and as this test's host does, or the pin
        // would say nothing: the ticks count's least significant byte
        // first.
        assert_eq!(
            u16::from_ne_bytes([1, 2]),
            0x0201,
            "the host is little-endian, as r9's processors are"
        );
        assert_eq!(&buf[8..16], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert_eq!(
            &buf[16..24],
            &[0x00, 0x18, 0x0d, 0x8f, 0, 0, 0, 0],
            "2.4 GHz (0x8f0d1800), least significant byte first"
        );
    }

    /// Reads do not affect the offset (cons(3)): two reads through the
    /// streaming convention (-1) both answer the whole record from its
    /// start and leave the chan's offset where it was, and an explicit
    /// offset is ignored rather than moved.
    #[test]
    fn bintime_reads_do_not_move_the_offset() {
        let mut c = bintime_chan();
        let mut buf = [0u8; 24];
        assert_eq!(c.offset, 0);
        for read in 1..=2 {
            let n = super::read(&mut c, &mut buf, u64::MAX).expect("read #c/bintime");
            assert_eq!(n, 24);
            assert_eq!(c.offset, 0, "read {read} left the offset alone");
            assert_eq!(
                native64(&buf[8..16]),
                STUB_CLOCK.ticks,
                "read {read} starts at the record's start"
            );
        }
        let mut c = bintime_chan();
        let n = super::read(&mut c, &mut buf, 100).expect("a read at an offset");
        assert_eq!(n, 24, "the offset is not the record's");
        assert_eq!(native64(&buf[0..8]), STUB_CLOCK.nsec);
        assert_eq!(c.offset, 0);
    }

    /// A short buffer gets the leading numbers whole — 16 bytes the
    /// nanoseconds and the ticks, 8 the nanoseconds, 7 nothing — and a
    /// longer one gets the record and no more.
    #[test]
    fn bintime_short_reads_give_the_leading_numbers() {
        let mut c = bintime_chan();
        let mut buf = [0u8; 32];
        assert_eq!(super::read(&mut c, &mut buf[..16], 0).unwrap(), 16);
        assert_eq!(native64(&buf[0..8]), STUB_CLOCK.nsec);
        assert_eq!(native64(&buf[8..16]), STUB_CLOCK.ticks);
        assert_eq!(super::read(&mut c, &mut buf[..8], 0).unwrap(), 8);
        assert_eq!(native64(&buf[0..8]), STUB_CLOCK.nsec);
        assert_eq!(super::read(&mut c, &mut buf[..7], 0).unwrap(), 0);
        assert_eq!(super::read(&mut c, &mut buf, 0).unwrap(), 24);
    }

    /// The commands the stub clock was handed, in order.
    static STUB_ADJUSTS: Mutex<Vec<crate::tod::Adjust>> = Mutex::new(Vec::new());

    /// The stub clock's write hook: it records the command and answers
    /// that it was done.
    fn stub_adjust(adjust: crate::tod::Adjust) -> crate::Result<()> {
        STUB_ADJUSTS.lock().unwrap_or_else(|p| p.into_inner()).push(adjust);
        Ok(())
    }

    /// Install the stub clock's hooks ONCE: the reading's and the
    /// writing's (each asserts on a second registration).
    fn install_clock_hooks_once() {
        install_clock_hook_once();
        static ONCE: Once = Once::new();
        ONCE.call_once(|| super::set_clock_adjust_hook(stub_adjust));
    }

    fn stub_adjusts() -> std::sync::MutexGuard<'static, Vec<crate::tod::Adjust>> {
        STUB_ADJUSTS.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A `#c/bintime` command record: a letter and its numbers, each as a
    /// program on this processor writes it.
    fn record(letter: u8, numbers: &[&[u8]]) -> alloc::vec::Vec<u8> {
        let mut buf = alloc::vec![letter];
        for number in numbers {
            buf.extend_from_slice(number);
        }
        buf
    }

    /// A walked `#c/bintime` chan.
    fn bintime_walked() -> Chan {
        let root = root_chan();
        super::walk(&root, b"bintime").expect("#c/bintime exists")
    }

    /// The three commands reach the clock whole, each answering what it
    /// took; what stands after a command is not the file's; and the
    /// offset is not the write's, as it is not the read's.
    #[test]
    fn bintime_writes_reach_the_clock() {
        install_clock_hooks_once();
        install_user_hooks_once();
        let _seam = seam_guard();
        set_stub_user(b"glenda");
        let mut c =
            super::open(&bintime_walked(), crate::dat::OWRITE).expect("OWRITE on #c/bintime");
        stub_adjusts().clear();
        let n = record(b'n', &[&1_700_000_000_123_456_789u64.to_ne_bytes()]);
        assert_eq!(super::write(&mut c, &n), Ok(9));
        let mut longer = record(b'd', &[&(-1_000_000_000i64).to_ne_bytes(), &2u32.to_ne_bytes()]);
        longer.extend_from_slice(b"after");
        assert_eq!(super::write(&mut c, &longer), Ok(13));
        let f = record(b'f', &[&2_496_000_000u64.to_ne_bytes()]);
        assert_eq!(super::write(&mut c, &f), Ok(9));
        assert_eq!(
            *stub_adjusts(),
            [
                crate::tod::Adjust::Nanoseconds(1_700_000_000_123_456_789),
                crate::tod::Adjust::Drift { delta: -1_000_000_000, period: 2 },
                crate::tod::Adjust::Frequency(2_496_000_000),
            ]
        );
        assert_eq!(c.offset, 0, "a write does not move the offset");
        // A read through the same chan still answers the record: the file
        // is read and written through one descriptor.
        let mut buf = [0u8; 24];
        assert_eq!(super::read(&mut c, &mut buf, u64::MAX).expect("read #c/bintime"), 24);
    }

    /// What is no command is refused with the donor's words and reaches
    /// no clock: a record too short for its letter, a letter that is none
    /// of the three, a rate of zero, a time before the epoch.
    #[test]
    fn bintime_refuses_what_is_no_command() {
        install_clock_hooks_once();
        install_user_hooks_once();
        let _seam = seam_guard();
        set_stub_user(b"glenda");
        let mut c =
            super::open(&bintime_walked(), crate::dat::OWRITE).expect("OWRITE on #c/bintime");
        stub_adjusts().clear();
        for bad in [
            alloc::vec![],
            alloc::vec![b'x', 0, 0, 0, 0, 0, 0, 0, 0],
            record(b'n', &[]),
            record(b'n', &[&0u16.to_ne_bytes()]),
            record(b'd', &[&0u64.to_ne_bytes()]),
            record(b'f', &[&0u64.to_ne_bytes()]),
            record(b'n', &[&(i64::MIN as u64).to_ne_bytes()]),
        ] {
            assert_eq!(super::write(&mut c, &bad), Err(crate::tod::EBADTIMECTL), "{bad:?}");
        }
        assert!(stub_adjusts().is_empty(), "nothing reached the clock");
    }

    /// The write-open is the hostowner's (the donor's file is 0664, eve's)
    /// — refused at open, and at the write for a descriptor opened to
    /// read — while anyone may read; and the directory listing and the
    /// stat record carry the file, its length and its mode.
    #[test]
    fn bintime_is_the_hostowners_to_write_and_listed() {
        install_clock_hooks_once();
        install_user_hooks_once();
        let _seam = seam_guard();
        set_stub_user(b"nobody");
        let walked = bintime_walked();
        assert_eq!(walked.qid.path, crate::devcons::QID_BINTIME);
        assert_eq!(super::open(&walked, crate::dat::OWRITE).err(), Some(super::EBINTIMEPERM));
        assert_eq!(super::open(&walked, crate::dat::ORDWR).err(), Some(super::EBINTIMEPERM));
        stub_adjusts().clear();
        let mut read_only = super::open(&walked, crate::dat::OREAD).expect("OREAD for anyone");
        let n = record(b'n', &[&1u64.to_ne_bytes()]);
        assert_eq!(super::write(&mut read_only, &n), Err(super::EBINTIMEPERM));
        assert!(stub_adjusts().is_empty(), "nothing reached the clock");

        set_stub_user(b"glenda");
        let mut hostowner =
            super::open(&walked, crate::dat::OWRITE).expect("the hostowner's OWRITE");
        assert_eq!(super::write(&mut hostowner, &n), Ok(9));
        assert_eq!(*stub_adjusts(), [crate::tod::Adjust::Nanoseconds(1)]);

        let mut sb = [0u8; 512];
        super::stat(&walked, &mut sb).expect("stat");
        // The stat record's fields (StatWriter's layout): the length at
        // 33..41, the mode four-byte-word before the two time words.
        let length = u64::from_le_bytes(sb[33..41].try_into().expect("eight bytes"));
        let mode = u32::from_le_bytes(sb[21..25].try_into().expect("four bytes"));
        assert_eq!(length, 24);
        assert_eq!(mode, 0o664);
        let mut c = root_chan();
        let mut buf = [0u8; 2048];
        let n = super::read(&mut c, &mut buf, 0).expect("root listing");
        let listing = &buf[..n as usize];
        assert!(
            listing.windows(9).any(|w| w == [7, 0, b'b', b'i', b'n', b't', b'i', b'm', b'e']),
            "the listing names bintime"
        );
    }

    // -------------------------------------------------------------------
    // #c/swap
    // -------------------------------------------------------------------

    static SWAP_KICKS: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

    fn stub_swap_snapshot() -> super::SwapSnapshot {
        super::SwapSnapshot {
            total_mem_bytes: 256 * 1024 * 1024,
            kernel_pages: 1024,
            user_used_pages: 3000,
            user_total_pages: 64512,
            swap_used_pages: 42,
            swap_total_pages: 65536,
            kheap_used_bytes: 4 * 1024 * 1024,
            kheap_max_bytes: 32 * 1024 * 1024,
            zram_bytes: 128 * 1024,
            zram_arenas: 3,
            passes: 7,
            pages_out: 50,
            pages_in: 8,
            incompressible: 2,
            swap_full: 0,
            quarantine_len: 1,
            epoch_seq: 99,
            tier2_used: 5,
            tier2_cap: 64,
            tier2_spills: 6,
            tier2_faults: 4,
            tier2_mac_errors: 1,
            tier2_discards: 2,
        }
    }

    fn stub_swap_kick() {
        SWAP_KICKS.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    }

    fn stub_swap_attach(_fd: u32) -> crate::Result<()> {
        Err(crate::swap::NO_BLOCK_DEVICE_MSG)
    }

    fn stub_swap_detach() -> crate::Result<()> {
        Ok(())
    }

    fn install_swap_hooks_once() {
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            super::set_swap_hooks(super::SwapHooks {
                snapshot: stub_swap_snapshot,
                kick_pager: stub_swap_kick,
                attach_fd: stub_swap_attach,
                detach: stub_swap_detach,
            })
        });
    }

    #[test]
    fn swap_walk_reads_at_offsets_and_lists_in_root() {
        install_swap_hooks_once();
        let root = root_chan();
        let walked = super::walk(&root, b"swap").expect("#c/swap exists");
        assert_eq!(walked.qid.path, super::QID_SWAP);

        let mut c = super::open(&walked, crate::dat::OREAD).expect("OREAD #c/swap");
        // Two streaming reads at small chunk size, then EOF.
        let mut first = [0u8; 40];
        let n1 = super::read(&mut c, &mut first, u64::MAX).expect("first chunk");
        assert_eq!(n1, 40);
        let mut rest = [0u8; 512];
        let mut full = Vec::new();
        full.extend_from_slice(&first[..n1 as usize]);
        loop {
            let n = super::read(&mut c, &mut rest, u64::MAX).expect("a chunk");
            if n == 0 {
                break;
            }
            full.extend_from_slice(&rest[..n as usize]);
        }
        let text = core::str::from_utf8(&full).expect("valid utf8");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "268435456 memory");
        assert_eq!(lines[1], "4096 pagesize");
        assert_eq!(lines[2], "1024 kernel");
        assert_eq!(lines[3], "3000/64512 user");
        assert_eq!(lines[4], "42/65536 swap");
        assert_eq!(lines[5], "4194304/33554432 kernel malloc");
        assert_eq!(lines[6], "0/0 kernel draw");
        assert_eq!(lines[7], "zram: bytes=131072 arenas=3");
        assert_eq!(
            lines[8],
            "pager: passes=7 out=50 in=8 incompressible=2 full=0 quarantine=1 epoch=99"
        );
        assert_eq!(
            lines[9],
            "tier2: used=5 cap=64 spills=6 faults=4 mac_errors=1 discards=2"
        );
        // Then r9's memory counters (their numbers are the palloc's).
        assert!(lines[10].starts_with("evictor: "), "{}", lines[10]);
        assert!(lines[11].starts_with("palloc.hash: "), "{}", lines[11]);
        assert!(lines.last().expect("lines").starts_with("blocks free="), "{lines:?}");

        // Explicit offset read matches substring.
        let mut mid = [0u8; 20];
        let nm = super::read(&mut c, &mut mid, 17).expect("explicit offset read");
        assert_eq!(&mid[..nm as usize], &full[17..17 + nm as usize]);

        // Root listing names swap.
        let mut rc = root_chan();
        let mut lbuf = [0u8; 2048];
        let ln = super::read(&mut rc, &mut lbuf, 0).expect("root listing");
        assert!(
            lbuf[..ln as usize].windows(6).any(|w| w == [4, 0, b's', b'w', b'a', b'p']),
            "root listing names swap"
        );
    }

    #[test]
    fn swap_write_start_twice_and_fd_refusal_respects_hostowner() {
        let _guard = seam_guard();
        install_user_hooks_once();
        install_swap_hooks_once();
        clear_stub_hostowner();

        let root = root_chan();
        let walked = super::walk(&root, b"swap").expect("#c/swap exists");
        let mut c = super::open(&walked, crate::dat::OWRITE).expect("OWRITE #c/swap");

        // "start" works even for a non-hostowner and is harmless twice.
        set_stub_user(b"alice");
        let before = SWAP_KICKS.load(core::sync::atomic::Ordering::SeqCst);
        assert_eq!(super::write(&mut c, b"start").unwrap(), 5);
        assert_eq!(super::write(&mut c, b"start\n").unwrap(), 6);
        assert_eq!(SWAP_KICKS.load(core::sync::atomic::Ordering::SeqCst), before + 2);

        // Decimal fd refused for non-hostowner (iseve() checked first).
        let err_non_eve = super::write(&mut c, b"3").unwrap_err();
        assert!(err_non_eve.contains("hostowner"), "got: {err_non_eve}");

        // Decimal fd under hostowner ("glenda") returns D-02/D-03 refusal.
        set_stub_user(b"glenda");
        let err_eve = super::write(&mut c, b"3\n").unwrap_err();
        assert_eq!(err_eve, crate::swap::NO_BLOCK_DEVICE_MSG);

        // Non-decimal garbage is rejected as bad arg.
        assert!(super::write(&mut c, b"bogus").is_err());
    }

    // -------------------------------------------------------------------
    // #c/sysname
    // -------------------------------------------------------------------

    /// The tests that touch the kernel's one system name, one at a time.
    static SYSNAME_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// A walked, unopened #c/sysname chan (the walk shape namec mints).
    fn sysname_chan() -> Chan {
        let root = root_chan();
        super::walk(&root, b"sysname").expect("#c/sysname exists")
    }

    /// Unset the name (the boot state: the donor's `sysname == nil`).
    /// Callers hold the name's lock.
    fn clear_stub_sysname() {
        let node = crate::mcslock::LockNode::new();
        super::SYSNAME.lock(&node).clear();
    }

    /// One stat(5) record: (name, qid path, mode, length).  The record is
    /// size[2] type[2] dev[4] qid[13] mode[4] atime[4] mtime[4] length[8],
    /// then the length-prefixed strings (dat.rs's StatWriter).
    fn dir_entry(record: &[u8]) -> (&[u8], u64, u32, u64) {
        let name_len = u16::from_le_bytes([record[41], record[42]]) as usize;
        let path = u64::from_le_bytes(record[13..21].try_into().unwrap());
        let mode = u32::from_le_bytes(record[21..25].try_into().unwrap());
        let length = u64::from_le_bytes(record[33..41].try_into().unwrap());
        (&record[43..43 + name_len], path, mode, length)
    }

    /// Every record of a #c root listing.
    fn dir_entries() -> Vec<(&'static [u8], u64, u32, u64)> {
        // SAFETY-free shape: the listing is rebuilt into a leaked Vec so
        // the returned names can be looked at after the walk.
        let mut rc = root_chan();
        let mut all = Vec::new();
        let mut buf = [0u8; 2048];
        loop {
            let n = super::read(&mut rc, &mut buf, u64::MAX).expect("root listing");
            if n == 0 {
                break;
            }
            all.extend_from_slice(&buf[..n as usize]);
        }
        let all: &'static [u8] = Box::leak(all.into_boxed_slice());
        let mut at = 0;
        let mut out = Vec::new();
        while at + 2 <= all.len() {
            let len = 2 + u16::from_le_bytes([all[at], all[at + 1]]) as usize;
            out.push(dir_entry(&all[at..at + len]));
            at += len;
        }
        out
    }

    /// The whole of an open #c file, read in small streaming pieces.
    fn read_all(c: &mut Chan) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 7];
        loop {
            let n = super::read(c, &mut buf, u64::MAX).expect("a read");
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
    }

    /// The stat(5) length of a #c file: the wire record's.
    fn length_of(c: &Chan) -> u64 {
        let mut sb = [0u8; 256];
        let n = super::stat(c, &mut sb).expect("a stat");
        dir_entry(&sb[..n as usize]).3
    }

    /// The donor's `#c/sysname` (devcons.c:623, mode 0664): unset it reads
    /// 0 bytes; a write stores the name, one trailing newline dropped and
    /// an embedded NUL ending it; a read is readstr's shape; the file is
    /// listed with its length.
    #[test]
    fn sysname_reads_empty_until_a_write_stores_the_name() {
        let _lock = SYSNAME_TESTS.lock().unwrap_or_else(|p| p.into_inner());
        let walked = sysname_chan();
        assert_eq!(walked.qid.path, super::QID_SYSNAME);

        // Unset: 0 bytes, a length of 0.
        clear_stub_sysname();
        let mut c = super::open(&walked, crate::dat::OREAD).expect("OREAD #c/sysname");
        assert!(read_all(&mut c).is_empty(), "unset, the file reads to its end at once");
        assert_eq!(length_of(&walked), 0);

        // A write stores the name; one trailing newline is dropped.
        let mut w = super::open(&walked, crate::dat::OWRITE).expect("OWRITE #c/sysname");
        assert_eq!(super::write(&mut w, b"r9box\n").expect("the write"), 6);
        let mut r = super::open(&walked, crate::dat::OREAD).expect("OREAD");
        assert_eq!(read_all(&mut r), b"r9box");
        assert_eq!(length_of(&walked), 5);
        // readstr honours the offset: from 2 the rest, from the end nothing.
        let mut mid = super::open(&walked, crate::dat::OREAD).expect("OREAD");
        let mut buf = [0u8; 64];
        let n = super::read(&mut mid, &mut buf, 2).expect("a read at 2");
        assert_eq!(&buf[..n as usize], b"box");
        assert_eq!(super::read(&mut mid, &mut buf, 5).expect("a read at the end"), 0);
        assert_eq!(super::read(&mut mid, &mut buf, 100).expect("a read past the end"), 0);
        assert_eq!(read_all(&mut r), b"", "a spent file stays spent");

        // No newline to drop; each write replaces the name; of two trailing
        // newlines the name keeps one.
        assert_eq!(super::write(&mut w, b"plain").unwrap(), 5);
        assert_eq!(read_all(&mut super::open(&walked, crate::dat::OREAD).unwrap()), b"plain");
        assert_eq!(super::write(&mut w, b"next\n").unwrap(), 5);
        assert_eq!(read_all(&mut super::open(&walked, crate::dat::OREAD).unwrap()), b"next");
        assert_eq!(super::write(&mut w, b"n\n\n").unwrap(), 3);
        assert_eq!(read_all(&mut super::open(&walked, crate::dat::OREAD).unwrap()), b"n\n");

        // The bounds — the donor's `n <= 0 || n >= sizeof buf`, 256: the
        // name before them stands.
        let err = super::write(&mut w, b"").err().expect("an empty write is refused");
        assert!(err.contains("bad arg"), "an empty write: {err}");
        let err = super::write(&mut w, &[b'x'; 256]).err().expect("a write of 256 is refused");
        assert!(err.contains("bad arg"), "a write of 256: {err}");
        assert_eq!(read_all(&mut super::open(&walked, crate::dat::OREAD).unwrap()), b"n\n");
        assert_eq!(super::write(&mut w, &[b'y'; 255]).unwrap(), 255);
        assert_eq!(length_of(&walked), 255);

        // A NUL inside the write ends the name there (a C string's).
        assert_eq!(super::write(&mut w, b"abc\0def").unwrap(), 7);
        assert_eq!(read_all(&mut super::open(&walked, crate::dat::OREAD).unwrap()), b"abc");
        assert_eq!(super::write(&mut w, b"abc\0\n").unwrap(), 5);
        assert_eq!(read_all(&mut super::open(&walked, crate::dat::OREAD).unwrap()), b"abc");

        // The root listing names it, 0664, with its length.
        let entry = dir_entries().into_iter().find(|e| e.0 == b"sysname").expect("listed");
        assert_eq!(entry, (b"sysname".as_slice(), super::QID_SYSNAME, 0o664, 3));

        clear_stub_sysname();
    }

    /// `#c/sysname` opens to read for anyone and to write for the
    /// hostowner alone — the donor's devpermcheck over mode 0664 (the
    /// bintime file's gate).
    #[test]
    fn sysname_is_the_hostowners_to_write() {
        let _guard = seam_guard();
        let _lock = SYSNAME_TESTS.lock().unwrap_or_else(|p| p.into_inner());
        install_user_hooks_once();
        clear_stub_hostowner();
        let walked = sysname_chan();
        set_stub_user(b"alice");
        assert!(super::open(&walked, crate::dat::OREAD).is_ok(), "anyone reads it");
        let err = super::open(&walked, crate::dat::OWRITE).err().expect("refused");
        assert!(err.contains("hostowner"), "got: {err}");
        assert!(super::open(&walked, crate::dat::ORDWR).is_err(), "read+write needs the write bit");
        set_stub_user(b"glenda");
        assert!(super::open(&walked, crate::dat::OWRITE).is_ok());
        assert!(super::open(&walked, crate::dat::ORDWR).is_ok());
    }
    /// `/dev/platformseed` is a read-only #c file of 32 boot-stable bytes
    /// fed by the arch entropy hook, and every read returns the same seed.
    #[test]
    fn platformseed_is_read_only_and_boot_stable() {
        static ONCE: Once = Once::new();
        fn stub_seed(buf: &mut [u8]) -> usize {
            let seed: [u8; 32] = core::array::from_fn(|i| (i as u8).wrapping_mul(7).wrapping_add(3));
            let n = buf.len().min(seed.len());
            buf[..n].copy_from_slice(&seed[..n]);
            n
        }
        fn stub_jitter() -> u64 {
            0
        }
        ONCE.call_once(|| {
            super::set_random_hooks(super::RandomHooks {
                rng_seed: stub_seed,
                jitter: stub_jitter,
            })
        });
        let root = root_chan();
        let walked = super::walk(&root, b"platformseed").expect("#c/platformseed exists");
        assert_eq!(walked.qid.path, super::QID_PLATFORMSEED);
        assert_eq!(length_of(&walked), 32);
        assert!(super::open(&walked, crate::dat::OWRITE).is_err(), "read-only");
        let mut c = super::open(&walked, crate::dat::OREAD).expect("OREAD");
        let first = read_all(&mut c);
        assert_eq!(first.len(), 32);
        let expected: Vec<u8> = (0..32u8).map(|i| i.wrapping_mul(7).wrapping_add(3)).collect();
        assert_eq!(first, expected);
        let mut c2 = super::open(&walked, crate::dat::OREAD).expect("OREAD again");
        assert_eq!(read_all(&mut c2), expected, "stable for the boot");
        let listed = dir_entries();
        assert!(listed.iter().any(|(name, qid, mode, _)| {
            *name == b"platformseed" && *qid == super::QID_PLATFORMSEED && *mode == 0o444
        }));
    }

    #[test]
    fn reboot_write_invokes_the_arch_hook_for_the_hostowner() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        fn hook() -> crate::Result<()> {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        static ONCE: Once = Once::new();
        let _guard = seam_guard();
        install_user_hooks_once();
        ONCE.call_once(|| super::set_reboot_hook(hook));
        set_stub_user(b"glenda");
        let root = root_chan();
        let chan = super::walk(&root, b"reboot").expect("#c/reboot exists");
        let mut writer = super::open(&chan, crate::dat::OWRITE).expect("OWRITE on #c/reboot");
        let before = CALLS.load(Ordering::SeqCst);
        assert_eq!(super::write(&mut writer, b"reboot").expect("reboot write"), 6);
        assert_eq!(CALLS.load(Ordering::SeqCst), before + 1);
        set_stub_user(b"norbert");
        let err = super::write(&mut writer, b"reboot").expect_err("non-hostowner refused");
        assert!(err.contains("hostowner"), "{err}");
        set_stub_user(b"glenda");
    }
}

#[cfg(test)]
mod mnt_bridge_tests {
    use super::*;

    #[test]
    fn dev_mnt_ctl_walks_to_the_mesh_control_file() {
        let root = attach();
        let mnt = walk(&root, b"mnt").expect("the /dev/mnt directory");
        assert_eq!(mnt.qid.typ, QTDIR);
        let ctl = walk(&mnt, b"ctl").expect("the /dev/mnt/ctl bridge");
        assert_eq!(ctl.dev, crate::dat::DEV_MESH);
        assert_eq!(ctl.qid.path, crate::mesh::MESH_CTL);
        assert_eq!(ctl.qid.typ, QTFILE);
    }

}
