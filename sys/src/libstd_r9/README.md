# `sys/src/libstd_r9` — the Rust `std` for r9's userland

Phase 9 (Milestone STD).  Ordinary Rust — `std`, no `#![no_std]`, no
libc — for programs that run on r9 as ELF64, which the kernel loads by
their program headers (plan 09-18; until it, as Plan 9 `a.out`).

**What this is.**  Upstream `std` plus a small overlay: custom targets
(`targets/x86_64-unknown-r9.json` and `targets/aarch64-unknown-r9.json`,
`"os": "r9"` — a name rustc accepts and has never heard of), a set of r9
backend files placed path-for-path over `std`'s own tree (`overlay/files/`,
29 `.rs` files), and thirty-three exact-string
edits to `std`'s files — twenty-eight selecting an r9 arm, and five
(plan 09-13) a join's answer, a path's being absolute and a rendezvous
channel's packet (the nine of plan 09-01, the three of plan 09-07, the
two of plan 09-08, the five of plan 09-09, the one of plan 09-10, the
four of plan 09-11, the two of plan 09-12, the two of plan 09-19, the
five of plan 09-13).  The backends speak
Plan 9 syscalls directly (`overlay/files/std/src/sys/pal/r9/raw.rs`):
no POSIX layer, as the design's IG-L01 says.  The decision and the
reasoning are in `.planning/phases/09-milestone-std-libstd-r9-native-standard-library/09-CONTEXT.md`
(D-01); what the kernel gives and what `std` needs is its `09-RESEARCH.md`.

```
sys/src/libstd_r9/
├── overlay/files/std/src/
│   ├── os/fd/                   std::os::fd: r9's copies of upstream's module
│   │                            (plan 09-19) — a signature directory (see "Unsafe")
│   ├── os/r9/                   std::os::r9: r9's own platform module — the name
│   │                            space, a service posted, the fork and the wait
│   │                            (plan 09-19) — a signature directory (see "Unsafe");
│   │                            fs.rs: OpenOptionsExt, PermissionsExt
│   ├── sys/                     the r9 backends, path-for-path with std's tree
│   │   ├── pal/r9/              raw.rs (the syscalls), rt.rs (the entry point; a
│   │   │                         thread's spawn and join; a child's fork and
│   │   │                         exec; a descriptor adopted, borrowed, the stdio's), futex.rs (std's futex over rendezvous),
│   │   │                         waiters.rs (its queue), mod.rs, os.rs,
│   │   │                         r9err.rs (the error table)
│   │   ├── alloc/r9.rs          dlmalloc over brk_; a process's large buffers
│   │   │                         in one shared segment
│   │   ├── fs/r9.rs             std::fs: files, directories, stat(5) records
│   │   ├── io/error/r9.rs       io::Error from errstr
│   │   ├── io/is_terminal/r9.rs IsTerminal: the console by fd2path
│   │   ├── random/r9.rs         #c/urandom
│   │   ├── thread/r9.rs         std::thread (the shape; the raw half is rt.rs)
│   │   ├── thread_local/key/r9.rs  key-based TLS: a table per thread
│   │   ├── time/r9.rs           Instant and SystemTime (plan 09-10)
│   │   ├── process/r9.rs        std::process: Command, Child, ExitStatus
│   │   │                         (waitmsg.rs: the wait message read back)
│   │   ├── env/r9.rs            std::env: /env, a file a variable
│   │   ├── pipe/r9.rs           io::pipe(): two descriptors
│   │   ├── net/connection/r9.rs std::net: a socket is a conversation of the
│   │   │                         kernel's ip device (plan 09-12)
│   │   ├── net/hostname/r9.rs   the host's name: #c/sysname
│   │   ├── stdio/r9.rs          descriptors 0, 1, 2
│   │   └── args/r9.rs           the [argc][argv…] block
├── targets/                     the target specs (x86_64 and aarch64)
├── ld/                          the user link layouts (an ELF64's: the text
│                                executable from 0x200000, the rodata read-only
│                                and the data writable, each on pages of its own)
└── examples/<name>/             example programs, each a Cargo workspace of its own
```

**How a program is built** (`cargo xtask std --arch x86-64 --program <name>`):

1. `xtask/src/std_overlay.rs` copies the toolchain's `library/` (the
   `rust-src` component of the pinned nightly) into
   `target/std-overlay/library` and applies the overlay — every edit an
   exact-string insertion with its anchor counted, so a toolchain that
   moved under us fails loudly instead of silently dropping an arm.
2. `cargo rustc -Zbuild-std=std,panic_abort
   -Zbuild-std-features=compiler-builtins-mem` builds `std` from that
   copy (`__CARGO_TESTS_ONLY_SRC_ROOT`) and the program against it, with
   the linker script passed to the final crate only, and with the xtask
   binary as `RUSTC_WRAPPER` — which takes cargo's lint cap off the `std`
   crate's command (see "Unsafe").
3. The ELF64 the link leaves is the program (`target/std/<arch>/<name>.elf`),
   with its symbols and no DWARF — the examples' profiles say so — which
   `cargo xtask symbolize <elf> <pc>…` reads to name the address a fault
   printed.

**How a program enters an image.**  A manifest entry with
`source = "rust"` and `from = "target/std/<arch>/<name>.elf"`
(`xtask/manifests/amd64/chain.toml`); the chain image carries the
examples, and the gate `nix run .#boot-r9-std-x64` builds one, assembles
the image, boots it at `-smp 2` and requires the program's lines.  On
aarch64 the arm64 tree has no chain image: `bootfs` is its chain, the
examples are staged there under `/arm64/bin`, and the gates are
`nix run .#boot-r9-std-a64` and `nix run .#boot-r9-std-suite-a64`
(plan 09-14).  Its `_start` is the ELF entry at 0x10000, and the kernel
enters with x0 = the Tos and SP on the `[argc][argv…]` block.

**A program is `fn main` and nothing else.**  The entry point is in the
overlay (`pal/r9/rt.rs`): the ELF header names `_start`, the image's
first byte, the kernel enters it with the Tos pointer in AX and the
`[argc][argv…]` block at SP, and `_start` calls the C `main` rustc
generates.

**Files (plan 09-07, STD-02).**  `std::fs`, `std::io` and paths work over
Plan 9 files: `fs/r9.rs` speaks `open`, `create`, `pread`, `pwrite`,
`seek`, `stat`, `fstat`, `remove`, `dup` and `fd2path` directly, decodes
the stat(5) record itself (the kernel has no `Dir`), and lists a directory
by reading its records at growing offsets.  A name's `..` is resolved
only where the resolved name opens the same file (through a mount point
the file server's `..` is not the lexical parent).  `rename`,
`set_permissions` and `set_times` are `wstat`, which every device of the
kernel refuses today: they answer with the kernel's words.  A path is
absolute by its root alone, as it is on every unix (`sys/path/unix.rs`
keeps a list of the targets that take it without the family, and r9 was
not on it until plan 09-13's suite asked), and `create_dir` closes the
directory's descriptor the `create(2)` opens (until the same suite, one
leaked a directory, and a chain of them filled the table).  The example
`fstest` is the gate's leg (32 checks), run against a `ramfs` the gate
mounts on `/tmp`.

**Descriptors (plan 09-19, STD-02).**  `std::os::fd` works: r9's copies of
upstream's `os/fd/{mod,raw,owned}.rs` — the types and the traits as
upstream has them, over r9's floors where upstream names `libc` or
`std::os::unix::io` — with upstream's module declared for r9 by the
overlay's one edit of the plan.  A descriptor is the kernel's number, a
slot of the process's table: `OwnedFd` closes it at its drop, its
`try_clone` is `dup(2)`, and `BorrowedFd` borrows it under a lifetime.
`From` and `Into<OwnedFd>` are offered for `fs::File`, the two pipe ends
and a child's three streams; `AsFd` and `AsRawFd` besides for the standard
streams and their locks and the three socket types — a socket is a
conversation that keeps more than its descriptor, so no conversion — and
`IsTerminal` reaches the two descriptor types.  One fact of the kernel,
pinned as it has it and named in the leg: a dup is a value copy of the
channel (`port/src/dat.rs`, `Chan::dup`), so the copy begins where the
original stood and the two offsets part after it, where Plan 9 keeps the
one; `#d/N` is that same dup, as the donor's dup(3) says.  The example
`srvtest` is the gate's leg (leg 4k of the x86_64 std gate, 28 checks):
the fork's two checks open it, these ten come next, the name space's ten
after, and six for a Rust 9P server over `r9-9p` posted at `/srv/srvtest`
and mounted on `/mnt`, exercised through `std::fs` (64 KiB each way).

**The name space (plan 09-19, STD-02).**  `std::os::r9` is r9's own
platform module, as `std::os::unix` is unix's — declared for r9 by the
overlay's second edit of the plan, and stable at birth.  Every call in
it is the kernel's own, made through the floors (`pal/r9/raw.rs` gained
`bind`, `unmount`, `mount` over a five-argument trap, and `rfork_here`),
and every function is safe to call.  `bind` and `unmount` change the
caller's name space under `MountFlags` (`MREPL`, `MBEFORE`, `MAFTER`,
`MCREATE`, `MCACHE`), and what is bound leaves by its name.  `mount`
takes a conversation's descriptor, an authentication descriptor where
there is one (the kernel refuses one this era), the point, the flags and
the attach name; the descriptor stays open, as `mount(2)` keeps it.
`rfork_self(Rfork)` is `rfork(2)` on the caller alone — `Rfork` has no
`RFPROC` and the floor clears it, so the call cannot return twice: the
caller's descriptor table, name space, environment group, note group or
rendezvous group becomes a copy or a new empty one.  A thread is a
process of the family, sharing the family's table and name space
(measured: a descriptor a thread opens is its parent's by number), and
`rfork_self(Rfork::RFFDG)` there makes the thread's table its own,
`RFNAMEG` its name space.  `post_service` is the donor's `postfd`
(lib9p/srv.c): `/srv/<name>` at 0600, close-on-exec and remove-on-close,
its text the descriptor's decimal number — the kernel's `#s` takes digits
alone — and the file returned is the posting's: a client that opens the
name gets the descriptor's file, a dup of the posting keeps the entry,
and the last of them takes it (measured).  `os::r9::fs` adds
`OpenOptionsExt` — `mode`, `close_on_exec`, `remove_on_close` — and
`PermissionsExt`, the mode word read back.  Plan 9 has no umask, and a
file server keeps what it keeps of the bits asked: the donor's ramfs
masks a new file's by its parent directory's (a file of its root, 0775,
asked 0666, is 0664), where the kernel's service device keeps them as
asked.  Measured: a file opened close-on-exec and given as a child's
standard stream is gone at the child's exec — which is how the donor's
libthread `procexec` learns that an exec took; and a file of `/env`
opened remove-on-close goes with its dup's last close.

**The fork and the wait (plan 09-19, STD-05).**  `std::os::r9::fork(child)`
is `fork(2)` as the donor's libc makes it —
`rfork(RFPROC | RFFDG | RFREND)`: a process of its own with a copy of
the descriptor table; its name space, environment group and note group
its parent's — as a closure: the child runs `child`, which never
returns, and the parent gets its pid.  It is the overlay's one public
`unsafe fn` that is no trait's method, and for what it asks of the
caller and nothing else: the child is the parent's whole memory as it
stood at the call, so no other thread may be running (or the child must
exec at once).  `wait()` is `await(2)`, answering a `WaitMsg` — the
child's pid and its exit message, the code it spells read back — or
`None` when no child is left.  A thread is `RFNOWAIT`, and a
`Command`'s child is forked and awaited by the thread the std starts for
it, so a child of `fork` is what `wait` has to answer (measured: the
child's own `wait()` says it has none).  **The arena.**  A large buffer
lives in a `shared` segment, one page map for every process that forks
with it attached, so a child that stays in the image would hand its
parent's pages out again from its copy of the bookkeeping — a child
forked to exec is safe by the discipline the allocator's paragraph
states.  The floor's `fork_under` has the child take leave of its
parent's arena before any of its code runs (the allocator's
`left_the_parent`: `segdetach(2)`, and the bookkeeping as it was before
the first allocation), and the child attaches a segment of its own at
its first large allocation.  Shown red and green: with the leave taken
out, the parent's next zeroed large buffer came back carrying the
child's bytes (`09-19-RED.log`).  A large buffer of the parent's is not
the child's to read, write or drop after that.

**`r9-9p` (plan 09-19).**  The 9P2000 protocol is a std crate of its own
under `examples/`, a library alone beside `cmdlib`: the message set, the
stat record, framing and a serve loop — Harvey's `convM2S`, `convS2M`,
`convD2M`, `convM2D`, `statcheck` and `read9pmsg`, and lib9p's `srv()`
without its threads — in safe Rust (`forbid(unsafe_code)`), and
factotum's first surface.  A client needs `Msg`, `Stat`, `read_message`
and `write_message`; a server has besides `serve(conn, handler)`, one
conversation at a time over a `Handler` — the donor's `Srv` functions,
one a method.  Pinned against the donor as it is compiled, by two
oracles kept outside the tree (`09-19-RED.log`): the codecs over 516,929
cases and the serve loop over 64,190 conversations, the donor's own C
read and run beside the crate — no difference where the donor ends
well, and every death of its process an error that ends the
conversation here.  The crate's tests keep 78 of the donor's answers to
the scripted conversations (`tests/donor.txt`).  Where it is not the
donor, its docs say so: what the wire cannot count in sixteen bits it
refuses, where the donor writes a length it cannot read back; and a
`Tflush` of itself, a walk from an authentication fid and a read under a
negotiated msize under 24 — lib9p never answers the first, faults on the
second and aborts on the third — are answered here.

**`factotum` (plan 06-01, USER-05).**  The first real system daemon built
against `libstd_r9` and `r9-9p`, pulled forward into Phase 6 by D-03.  Its
pure core (`examples/factotum/src/lib.rs`, `#![forbid(unsafe_code)]`, zero
crates.io dependencies, listed in `xtask/src/testuser.rs::USER_CORES`) holds
Plan 9 DES (7-byte-stride overlapping `encrypt`/`decrypt`, `passtokey`,
`des56to64`), SHA-1/HMAC-SHA1/`mkcap`, the `libauthsrv` wire codecs,
`Nvrsafe`, `/net/cs` + `/lib/ndb/local` lookup, attribute lists, keyring,
`pass`, `p9sk1` (client/server/`speakfor`/`mkserverticket`), `p9any` (v1
server + v1/v2 client), `rpc`/`ctl`, and `FactotumFs<E: Env>` over
`r9_9p::Handler` — pinned against Harvey's C as compiled over
140,920 crypto/wire cases and 22,094 protocol/RPC commands with
0 differences.  Its thin r9 shell (`examples/factotum/src/main.rs`) holds
one `unsafe` block (`std::os::r9::fork` while single-threaded), opens
`#¤/caphash`, posts `/srv/<svc>` (`0666 | OCEXEC | ORCLOSE`), isolates the
daemon child (`RFNAMEG | RFNOTEG`, `#p/<pid>/ctl` `private`/`noswap`), and
mounts `/mnt` `MBEFORE` in the parent before exiting 0.  On x86_64 it
replaces Harvey's `/amd64/bin/hfactotum` in `cpu`, `auth`, `services`, and
`tier`.  Plan 09-14 builds it for aarch64 and starts it from the std
gate; its live `factotumtest` leg is not a stage there — the
p9sk1-over-loopback check answers an empty cap on aarch64 where x86_64
passes all 12, recorded as the plan's finding for the owner.  The example `factotumtest`
(`#![forbid(unsafe_code)]`, 12 checks) is leg 4l of the x86_64 std gate
(355 stages total).

**Threads (plan 09-08, STD-04; the spawner's stack shared since plan
09-16).**  `std::thread` and `thread_local!` work: a thread is a process
the std forks with `rfork(RFPROC|RFMEM|RFNOWAIT|RFSTACK)` — `RFSTACK` is
r9's own — the family shares its heap and its statics, and the spawning
thread's stack pages are the thread's too: a `thread::scope`'s thread
borrows the heap, the statics and the locals of the spawner's stack as
upstream means it to (until plan 09-16 the fork copied that stack, and a
local was a copy the thread never saw — nettest's burst measured it, a
barrier on that stack was two; thrtest's four scope checks measure it the
other way now); each thread has a stack of its own (a `memory` segment
with a read-only guard page below it, which the kernel starts the thread
on) and a thread-local table of its own, found through the pointer in the
top of its Tos page — the one page of the spawner's stack that stays its
own copy; a join is made on a packet of the shared heap.
`available_parallelism` reads `#c/sysstat` — Plan 9's file (cons(3))
since 2026-12-04: one line per processor, ten numbers each, and nothing
else, a write resetting the counts — and answers the number of lines.

**The join and the exit (plan 09-13, STD-07).**  Two things a thread
could not do until this plan, and the std's test suite could not run
without: a join ANSWERS a thread that died without its last step, and a
program's exit ends its threads.  A thread's last step says it is done
on the packet, and a join that finds the word takes no syscall.  Any
other join asks the kernel: `#p/<pid>/ctl` takes `waitstop` (proc(3),
the donor's `procstopwait`; the kernel's own half of the plan), whose
write returns when the process has exited, however it exited — a panic
aborts the thread (the profile aborts, and a thread is a process), a
fault or a `kill` note kills it — and the join is then `Err`, a
panicked thread's answer on every platform.  Until the plan the join was
a rendezvous the last step woke, and such a joiner waited for good.
The exit: the pids of the family's threads sit in one table of the
memory the family shares
(`overlay/files/std/src/sys/pal/r9/family.rs`, plain atomics, compiled
on the host too — `xtask/tests/family_threads.rs`), and
`std::process::exit` and the main thread's abort post the note `kill`
to each and wait, bounded, until they are gone: a child with a thread
asleep ends at once, where it waited the thread out with its pipes in
the thread's hand.  A fork that stays in the image (`std::os::r9::fork`)
clears its copy of the table: the child's exit must not end its
parent's threads.  What stays as it was, and is the plan's record of
what is not built: a thread that ends without its last step runs no
destructor of its own and leaks its closure; a `thread::scope` does not
return round such a thread (the scope counts a packet only the last
step closes); a main thread the kernel kills outright leaves its
threads; and a thread parked in `rendezvous(2)` — on a mutex, a
channel's receive, a condvar — is left by the exit, the kernel looking
for no note there where the donor's `postnote` pulls the sleeper out.
So is a thread taken for but never named: a slot is reserved for a
thread before its fork and filled with its pid after the fork answers,
and a spawner the `kill` takes on that answer's return to user space
never fills it — the thread it forked is in the kernel, and no kill of
the exit's names it (upstream's `sync` leaves a receiver so: its spawner
killed on its fork's return, its sender gone with a thread killed before
it dropped it, and it parked for good with no note ever posted to it).
Where a thread is left — named or not — the exit closes the program's
descriptors itself (`os::release`): it asks the family's table whether
any slot is still taken, and closes all 32.  The thread holds no pipe of
the program's, and a parent reading its output sees the end; the suite
pins each shape
(`process::a_child_that_leaves_a_thread_parked_answers_output_whole_at_its_exit`,
its abort, and
`process::a_child_that_leaves_a_thread_its_thread_spawned_answers_output_whole_at_its_exit`).
The thread itself stays — a process of the kernel's, its stack and its
slot in the family's table — until a note reaches a sleeper: the donor's
answer, and not built here.
A child waiter of a live child is not one of these: `await(2)` takes a
note since the plan's kernel fix, and the `kill` ends it where it
waits.  The example `thrtest` is the gate's
leg (25 checks: the plan's five are a join answered for a panicked, a
faulted and a killed thread, and a child's exit and abort each ending a
sleeping thread).

**A channel of capacity zero (plan 09-13, STD-07).**  `sync_channel(0)`
— `sync::mpmc::zero`, the rendezvous channel — hands each message over
in a packet the side that parks first offers, and the side that comes
later writes the message into or reads it out.  Upstream keeps that
packet on the parked side's stack, and on r9 a thread maps its own stack
and its spawner's, not another thread's (the threads paragraph above).
From a thread's spawner the hand-over was a user fault (`user fault:
unresolvable addr=…`: the receive reading a sender already parked, the
send writing a receiver already parked), and between two sibling
threads there was no fault to see: the side that came later found no
packet of the other's, and the two spun for good — a silent hang, with
the test's pipes in a thread's hand and the harness waiting on them.
The std's own suite lost that race under TCG.  The overlay's three
edits to `sync/mpmc/zero.rs` put the packet in the heap, which the
family shares: the parked side frees it once the other is done with it,
as upstream's leaves its frame.  A hand-over is the one small allocation
more.

**The suite (plan 09-13, STD-07).**  This file's claims are executable:
`sys/src/libstd_r9/tests` is `stdsuite`, one libtest binary with a module
per backend, a member of the chain image (`/amd64/bin/stdsuite`), libtest
running each test in a process of its own and reading its output through
pipes — the mode the suite's gate keeps, where a descriptor a thread
held past its test's exit was the harness's hang, not a test's failure
(the exit closes them now: "The join and the exit").
Its first run in a guest
(on x86_64; plan 09-14 built it for aarch64, where `/arm64/bin/stdsuite`
came to 137 passed, 0 failed and 15 ignored, and upstream's 28 tests to
29 of 29 held with one x86-only target pinned at zero)
found two defects of the std's own — `create_dir` leaked a descriptor a
directory, and `Path::is_absolute` answered false on r9 — both fixed in
the plan; and three of the kernel's, pinned as they stand with their
reasons in the tests: a sleep may end a tick early (`sleep(2)` counts
ticks from the one running, where the donor's timer counts nanoseconds
from now; std promises a sleep is never short), a note pulls no process
out of `rendezvous(2)` (so `Child::kill` does not end a child parked on
a mutex, a channel or a condvar; the donor's `postnote` pulls it out),
and through a mount a file server's error is `devmnt: server error`
(the server's own words go to the console, so the kind is none the std
can read).  A test named `not_built_…` is what the std does not build
(`Command` searches no `PATH`, `home_dir` is `None`), `limit_…` what the
kernel keeps as it has it.

**Upstream's tests (plan 09-13).**  Upstream's own tests of the std —
`library/std/tests` of the pinned nightly, twenty-eight programs — are
built for r9 into an image of the gate's own
(`xtask/manifests/amd64/suite.toml`, `/t/<name>`), and
`upstream/RESULTS.md` has a row each from the gate's last capture
(`cargo xtask std-upstream-report`).  Running them found four defects of
the kernel's, each fixed in the plan with its red kept, all on the one
descriptor table a family's threads share: `pipe` found its two slots
under one lock and filled them under another, so a sibling thread's open
landed in a slot about to be filled and was replaced unclosed (the donor
opens both ends first and installs the pair under the one lock); `fstat`,
`fwstat` and `seek` took the fd's chan out of its slot for the op's
duration, and a pipe's end took the slot; the last sharer of a table
decided "last" by a count it read while still holding its own reference,
so two threads leaving together drained it nobody and every pipe end in
it stayed open; and `await(2)` took no note, so a `Command`'s child
waiter outlived the exit that killed it, with the table.  The suite pins
the first two
(`thread::a_descriptor_is_its_own_thread_s_while_other_threads_make_pipes`)
and the last
(`process::a_program_that_leaves_a_grandchild_running_ends_and_its_output_is_whole`);
the kernel's host tests hold the third.  A third defect the run showed
was the std's own, not the kernel's — the rendezvous channel's packet on
a stack the other thread does not map ("A channel of capacity zero",
above), fixed in the overlay.  No test is left out of the gate's run:
the gate gives no skip, and the suite's own table says so of its
arguments (`cargo xtask suite-args` gives the threads alone).  One thing
of the kernel's stands as the plan's record: a thread parked in
`rendezvous(2)` takes no `kill`, and upstream's `sync` leaves threads
parked at a test's exit — a receiver whose sender never comes, and a
thread's thread no kill of the exit's names ("The join and the exit").
The std answers it where the harness stood: the exit releases the
program's descriptors, and the pipes the harness reads close.  The
kernel's answer is the donor's (`postnote` readies a sleeper), and the
owner's to decide.

**Sync (plan 09-09, STD-04).**  `std::sync` works: the mutexes, the
condition variables, `Once`, the channels and the thread parker are
upstream's futex-shaped locks, compiled as they are over
`pal/r9/futex.rs`.  A waiter sleeps in the kernel's rendezvous on a tag
only it uses — the kernel's rendezvous is symmetric, so a shared tag
would pair two waiters — and a waker finds it in a queue keyed by the
futex's address (`pal/r9/waiters.rs`: plain memory under one spin lock).
A timed park is a `sleep(2)` its waker ends with a note to
`/proc/<pid>/note`, answered by the floor's one handler; the backend reads
no clock, so a timeout is as long as the kernel's tick rounds it (the
deadline itself is `Instant`'s, plan 09-10).  The queue is tested on the
host (`xtask/tests/futex_waiters.rs` compiles the file by path), because
in a guest a waiter the queue drops is only a hang.  The example
`synctest` is the gate's leg (12 checks).

**Time (plan 09-10, STD-06).**  `std::time` works on the kernel's two
clocks.  `Instant::now` reads the processor's time-stamp counter (the
TSC on x86_64, `CNTVCT_EL0` on aarch64, which the kernel lets EL0 read)
and scales it by the rate the kernel publishes in the Tos
(`tos->cyclefreq`, read once): no syscall, about 20–40 ns under KVM.  `SystemTime::now` is
`#c/bintime`'s nanoseconds since the epoch — the file opened, read once
from its start and closed, three syscalls, about 5 µs — in the unix
shape (seconds signed, so the day before the epoch is one `SystemTime`).
The file takes the donor's three writes since the same plan (cons(3): a
set, a trim over a period, the clock's rate — the hostowner's), through
`std::fs`'s `OpenOptions`, read and write.
Each panics only when its clock is not there to be read: a rate of 0,
or a `#c/bintime` that will not open.  A timed wait keeps the sync
backend's shape — upstream computes the remaining `Duration` from
`Instant`, the kernel sleeps it — so a timeout is still as long as the
tick rounds it.  The example `timetest` is the gate's leg (11 checks:
each clock measured across a 100 ms sleep, `recv_timeout`,
`park_timeout`, and the kernel's three writes to `#c/bintime` with what
they refuse).

**Processes, the environment and pipes (plan 09-11, STD-05).**
`std::process`, `std::env` and `std::io::pipe` work.  A child is a fork and
an exec (`process/r9.rs`; the raw half is `pal/r9/rt.rs`): the parent builds
the child's paths, environment, argv and stream descriptors before the
fork, and the child, between the fork and the exec, touches no lock and no
heap — it dup's its streams onto 0, 1 and 2, closes every other descriptor,
sets its directory, writes its environment and execs.  It is forked
`RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND`: its descriptor table, name
space and environment group are copies, so a child never alters its
parent's.  Whether the exec took is learned through a pipe with one end
opened close-on-exec through `#d`, as the donor's libthread `procexec`
learns it: the kernel's sweep closes it — end of file there is an exec
that took, a byte the step that failed and the kernel's `errstr`.  `await`
answers only the process that forked, and every `std::thread` is a
process, so each child is forked by a waiter thread of its own, which
awaits it and puts the status where the `Child` finds it.  A status is the
exit message (D-06): empty is the code 0, a decimal the code, anything
else a message (`process/r9/waitmsg.rs`, compiled on the host too:
`xtask/tests/process_waitmsg.rs`).  `Child::kill` writes the note `kill` to
`/proc/<pid>/note`, and a kill posted at once after the spawn is the
child's end: the kernel's exec resets its note machinery before its
close-on-exec sweep (plan 09-11's kernel half; the module's doc has the
measurement that moved it).  `Command::output()` drains two pipes with
two threads.  `std::env` is `/env`: a variable is a file, read whole (a NUL
inside it a space, as every Plan 9 program reads it) and written by a
create.  `current_exe()` is `argv[0]` as the exec spelled it.  The example
`proctest` is the gate's leg (16 checks), run after the exit sweep; among
them, a child born with descriptors 0, 1 and 2 alone spawning a child of
its own, and a status's message reaching a file its stream was sent to.

**The network (plan 09-12, STD-03).**  `std::net` works over the kernel's
conversations (ip(3)): a socket is a conversation of the kernel's ip
device, reached through the floors and nothing else.  `/net`'s protocol
directory when the name space has it, and the kernel's own `#I0` when it
does not — the chain image has no `bind` and attaches nothing at `/net`,
so a program that finds no `/net` is not refused for it.  A conversation
is made by opening `clone` read-write (its descriptor is the ctl, and a
read of it is the conversation's number in decimal); a TCP stream keeps
the data file alone and opens the ctl by its number for the verbs it
needs.  A listener is `announce`, and `accept` opens `N/listen`; a
connect is `connect <ip>!<port>`, the write answering when the handshake
does.  A UDP socket is announced in `headers` mode, each datagram
carrying the kernel's 52-byte header; `connect` is the std's own (three
atomics), `recv` is not answered another sender's datagram, and
`send_to` goes wherever it is told.  What has no verb on the kernel is
refused as `Unsupported` with the reason in the message, never accepted
and never ignored: non-blocking (there is no mode and no poll), the
timeouts, a connect's deadline shorter than the kernel's 120 s, peek,
linger on, the read half of a shutdown, a listener for v6 alone,
broadcast and the multicast knobs.  No name is resolved: the kernel has
no resolver, a literal address never asks, and `(hostname, port)` is
refused.  `std::net::hostname` — unstable upstream — reads `#c/sysname`
(implemented in `port/src/devcons.rs` since 2026-12-08) and falls back to
`r9` if empty.  The example
`nettest` is the gate's leg (15 checks), after the process leg, on a
loopback venue the gate sets through `#I0` first.

**The allocator (plan 09-17, STD-06).**  A layout of two mebibytes or
more is whole pages of one `shared` segment the std attaches at a
process's first allocation, with `SG_CEXEC`; everything else is dlmalloc
over the break, as it was.  What the segment gives: a page is taken at
its first touch and a freed buffer's go back to the kernel at once
(`segfree(2)`); a buffer grows and is cut in place; every thread — each
a fork made after the attach — has the segment in its page tables; and a
fork made to exec copies none of its pages (a spawn with 64 MiB of large
buffers alive costs what one without does; over the break it cost
sixteen times that).  A child forked to exec allocates nothing between
its fork and its exec, so the arena stays its parent's until the new
image attaches its own.  A child forked to stay in the image
(`std::os::r9::fork`) takes leave of the arena at its fork instead
(`left_the_parent`) and attaches its own — the fork's paragraph says
why.  The heap serves what the segment cannot: a
layout aligned above the page, and the buffer past the table of spans
(1,024 alive at once).  The example `alloctest` is the gate's leg (12
checks), after the network leg.

**Unsafe.**  The policy is the kernel's (Phase 9's D-08), and it is
enforced.  The floor modules — `raw` (the syscall wrappers), `rt` (the
entry point; a thread's spawn, its packet and the join; a child's fork and
exec), the allocator's, `pal/r9/mod.rs` (and its `setenv` and `unsetenv`,
`unsafe fn` by std's signature, as `init` and `cleanup` are) and
`thread_local/key/r9.rs` (the table per thread) —
hold every `unsafe` under a `SAFETY:` comment; every other overlay file
says `#![forbid(unsafe_code)]`, `thread/r9.rs` among them (`Thread::new`
is `unsafe` by std's own signature, so `Thread` is defined in `rt` and
re-exported).  A new floor is the owner's approval.  Plan 09-19 (D-22)
added one more kind of file, the *signature directory*: `std::os::fd` must
declare upstream's `unsafe fn` signatures (`FromRawFd`'s method,
`borrow_raw`), `#![forbid(unsafe_code)]` rejects a declaration as well,
and what a module's file says reaches every submodule of it — so no file
under `std/src/os/fd` can say it.  `std/src/os/fd` is therefore named in
the lint's `SIGNATURES` — and `std/src/os/r9` since the fork joined the
module, its file declaring `fork`'s signature: no
operation under it, every file there saying
`#![deny(unsafe_op_in_unsafe_fn)]`, by which rustc fails the build on an
operation in a signature's body, and the list reviewed like the floors —
a signature directory that declares no signature fails the lint, as a
floor that holds no operation does.  Two locks hold that,
because the overlay is compiled inside a crate cargo rebuilds and cargo
caps the lints of every such crate with `--cap-lints allow`:

- **rustc's own lints.**  `cargo xtask std` puts the xtask binary between
  cargo and rustc (`RUSTC_WRAPPER`) and takes the cap off the `std`
  crate's command alone (`xtask/src/std_build.rs`).  A file's
  `#![forbid(unsafe_code)]` fails the build when it is broken, and std's
  own crate attributes (`#![deny(fuzzy_provenance_casts)]` among them)
  reach the overlay.  Until plan 09-07's repair these attributes were
  declarations the compiler never read
  (`09-07-SUMMARY.md`, "Found while verifying").
- **the SAFETY comments.**  clippy's `undocumented_unsafe_blocks` is the
  kernel's rule, and it is not a rustc lint; no clippy run reads a crate
  cargo rebuilds, so `cargo xtask test` reads the overlay instead
  (`xtask/src/overlay_lints.rs`): every `unsafe` block, function, impl,
  trait or extern block has a `// SAFETY:` comment above it — or, a
  function, an impl or a trait, a `# Safety` section in its documentation
  — and a file that holds an `unsafe` construct is one of the floors it
  names, or a signature directory's, where a declaration is all it may
  hold.  The lint reads the overlay's whole `std/src` (until plan 09-19,
  `std/src/sys` alone).

Every site is listed in `UNSAFE-AUDIT.md`; a new floor module is the
owner's approval, as in `port/`.
