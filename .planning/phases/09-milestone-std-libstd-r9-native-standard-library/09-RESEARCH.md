# Phase 9 Research — Milestone STD: the Rust `std` for r9's userland

**Gathered:** 2026-11-29, on `main` at `b557cad`.  Four read-only passes —
the kernel's userland ABI; the toolchain, the workspace and the image
pipeline; the planning documents that bind this phase; `std` itself in the
pinned nightly and the prior art — and one slice built in scratch and
booted: a program written with ordinary `std` running on r9.  Every
finding carries `file:line` (paths under `x86_64/src/` are written in
full; "the kernel" is x86_64 unless aarch64 is named).  Line numbers are
this tree's.  Nothing committed was changed; the slice lives under
`target/ap-debug/research-09/` (section 1).

This is the research the phase's discussion and planning read.  The
decisions it leaves to the owner are collected in `09-CONTEXT.md`.

## 0. The short version

1. **A `std` program has run on r9.**  `println!`, `Vec`, `HashMap` with
   real random keys, `env::args()`, `process::id()`, `eprintln!`, a heap
   through `brk_` — ordinary `std`, booted under KVM from the q35shell
   chain image and typed at rc's prompt.  The whole of it is: upstream
   `std` with eight dispatch edits and ten new files (910 lines) overlaid
   on the pinned sources, a custom target whose OS name rustc has never
   heard of, `elf2aout`, and a linker script (section 1).
2. **The mechanism is settled in principle and open by decision.**  rustc
   accepts `"os": "r9"` in a target JSON; cargo's `-Zbuild-std` builds
   `std` from a source tree it will take from one place only, which a
   copy-with-overlay satisfies.  The unix route (a libc, as Redox does)
   needs no std patch and a whole POSIX layer; IG-L01 says "no POSIX
   layer" (section 4, decision Q-01).
3. **The kernel's ABI is Harvey's wire contract**, verified at the
   instructions: number in BP, arguments in 8-byte slots at user SP+8,
   `SYSCALL`, result in AX, `-1` with `errstr` on failure.  A Rust
   wrapper is one naked function per arity (section 2.1).
4. **35 of 55 syscall slots are armed.**  No `segattach` family, no
   `wait` (`await` stands in), no `postnote` (a write to
   `/proc/<pid>/note`), no `fauth`; `nsec` fails on x86_64 (section 2.2).
5. **There is no thread-local storage mechanism.**  FS and GS bases are 0
   for every user process and never saved per process.  But every process
   owns a private Tos page at a fixed address whose top eight bytes
   nothing uses — thread-private storage with no syscall (sections 2.6
   and 4.5, decision Q-03).
6. **Process-table slots are never reused.**  A exited process keeps its
   slot forever; the table is "a boot-session fork BUDGET, not a
   concurrency bound" of 512 (2048 under the churn profile).  A `std`
   with threads and processes — and a test harness that runs each test in
   a subprocess — cannot live with that: the exit sweep is a prerequisite
   (section 2.5, decision Q-02).
7. **x86_64 has no wall clock and no `#c/bintime`; the kernel rejects
   TCP and UDP over IPv6.**  STD-06's `SystemTime` and STD-03's IPv6
   dial form depend on work the roadmap placed in Phase 6 (section 3,
   decision Q-05).
8. **`segattach` is not needed.**  Threads are `rfork(RFPROC|RFMEM)`
   processes sharing the heap; their stacks come from it, and large
   buffers grow the break.  STD-04 and STD-06 name `segattach` anyway;
   the owner's amendment letting it join the table is recorded under
   Phase 6 (decision Q-04).
9. **The image manifest cannot stage an r9-built file at a new path** —
   a `rust` entry must `replaces` a Harvey file — and a `std` crate that
   joined the Cargo workspace would break `cargo xtask build`, which
   sweeps `--workspace` with the kernel's target spec (section 5).
10. **The planning documents bind the shape, not the mechanism.**
    IG-D04 (locked): a full Rust `std` wraps Plan 9 syscalls before
    Track P.  IG-D02 (locked): `a.out` only, converted in-tree.  IG-D03
    (locked amended): the syscall list is closed.  They do not say how
    `std` is built, what `libstd_r9` is, what TLS mechanism exists, how a
    thread ends, or which tests "the std test suite" are (section 6).
    PROJECT.md carries no dated row for the 2026-11-29 decisions.

## 1. The slice: a `std` program on r9, in scratch

Everything here is under `target/ap-debug/research-09/`; none of it is
committed, and the committed shape is the plans' to choose.

### What was built

| Piece | What it is | Size |
|---|---|---|
| `build/x86_64-unknown-r9.json` | the target: `"os": "r9"`, rust-lld, static, `panic-strategy: abort`, `has-thread-local: false` | 18 lines |
| `overlay/apply.py` | copies the pinned `library/` (dereferenced, 48 MiB) and applies the overlay, every edit an exact-string insertion with its anchor counted | 113 lines |
| `overlay/files/std/…` | the overlay: 8 files edited (`std/Cargo.toml` and seven dispatch files), 10 new | 910 lines |
| `build/hello/r9-user.ld` | the user link layout: 40 header bytes at 0x200000, `_start` alone at 0x200028, data at the next 2 MiB boundary, `_end` after bss | 56 lines |
| `build/elf2aout.py` | the converter, a prototype of `xtask/src/elf2aout.rs` | 109 lines |
| `build/hello/src/main.rs` | the program: `_start` in module assembly, `fn main` with `println!`, `Vec`, `HashMap` | 45 lines |

The eight edits (each a `cfg_select!` arm or one dependency line):

- `std/Cargo.toml`: `target_os = "r9"` joins the targets `dlmalloc` is a
  dependency for.
- `sys/pal/mod.rs`, `sys/alloc/mod.rs`, `sys/stdio/mod.rs`,
  `sys/args/mod.rs`: a `target_os = "r9"` arm selecting `mod r9`.
- `sys/io/error/mod.rs`: the same, selecting `mod r9`.
- `sys/random/mod.rs`: the same, exporting `fill_bytes`.
- `sys/thread_local/mod.rs`: inside `pub(crate) mod key`, a
  `target_os = "r9"` arm (`mod racy; mod r9; …`).

The ten new files:

- `sys/pal/r9/raw.rs` (173): the naked syscall wrappers, `nr` constants,
  typed calls (`exits`, `errstr`, `open`, `close`, `brk_`, `pread`,
  `pwrite`).
- `sys/pal/r9/mod.rs` (54): `init`, `cleanup`, `unsupported`,
  `abort_internal`, `cvt` (`-1` becomes the interned `errstr`),
  `errno`.
- `sys/pal/r9/os.rs` (115): the `pal::os` items; `exit` spells the code
  in the exit message; `getpid` reads `#c/pid`.
- `sys/pal/r9/r9err.rs` (86): the error table — every distinct `errstr`
  message interned once; the slot is the "os error" number.
- `sys/alloc/r9.rs` (142): dlmalloc behind a spin lock, growing by
  `brk_` from `_end`; never shrinks.
- `sys/io/error/r9.rs` (41): `errno`, `error_string`,
  `decode_error_kind` (the kind is read off the kernel's words),
  `is_interrupted`.
- `sys/random/r9.rs` (23): `#c/urandom`.
- `sys/thread_local/key/r9.rs` (62): key-based TLS — one thread, one
  table for now.
- `sys/stdio/r9.rs` (112): descriptors 0, 1, 2 through `pread`/`pwrite`
  in streaming mode; `panic_output` is descriptor 2.
- `sys/args/r9.rs` (102): the `[argc][argv…]` block as `sys::init`
  received it.

Everything else in `std` fell to its `unsupported` backend and compiled:
threads, time, the filesystem, networking, pipes, processes, `sync`.

### The commands

```
python3 -I overlay/apply.py "$(rustc --print sysroot)/lib/rustlib/src/rust/library" lib
cd build/hello
__CARGO_TESTS_ONLY_SRC_ROOT=…/lib CARGO_TARGET_DIR=…/target \
  cargo rustc -Zbuild-std=std,panic_abort -Zbuild-std-features=compiler-builtins-mem \
  --target …/x86_64-unknown-r9.json -- -Clink-arg=-T…/r9-user.ld
python3 -I build/elf2aout.py …/target/x86_64-unknown-r9/debug/hello build/hello.aout
```

`std` compiles in about 14 s, the program links in 7 s (a warm host; the
dependencies were fetched from crates.io once).  The a.out is 151,666
bytes: text 135,114, data 16,512, bss 3,184, entry 0x200028.

### The boot

A scratch copy of the Harvey tree with `amd64/bin/ps` replaced by the
a.out (the Phase 1 spike's method, `.planning/milestones/v3.0-phases/01-…/spikes/S6-FINDINGS.md`),
`R9_HARVEY_DIR_AMD64=<scratch> cargo xtask qemu --arch x86-64 --config
q35shell --accel kvm`, the line `/bin/ps` typed at the prompt
(`run/console-hello.log`):

```
% /bin/ps
hello from std on r9: 1 argument(s), pid 5
heap works: 100 elements, sum 14950, vector at 0x4054b0
devcons: random seeded
hashmap works: m[answer] = 42
stderr works too
process 5 exited: ""
% 
```

The sum is right (Σ(3i+1) over 0..100 is 14950); `devcons: random seeded`
is the kernel's DRBG seeding itself for `HashMap`'s keys; rc prompts
again.  A second build exiting with code 7 (`run/console-exit.log`):

```
process 5 exited: "7"
% echo $status
7
```

### What building it taught (each cost a build to learn)

- **The target JSON is strict in this nightly.**  `target-pointer-width`
  and `target-c-int-width` are numbers (`64`, `32`), not strings.  An
  `os` string rustc does not know is accepted (`Os::Other("r9")`), and
  gives `target_os = "r9"`.
- **`rustc-abi` must be absent for an SSE userland.**  `x86-softfloat`
  (the kernel's setting) warns that the `soft-float` feature must be
  enabled; enabling it makes LLVM fail `compiler_builtins` with "Do not
  know how to soften the result of this operator".  The x86_64 linux
  target sets neither; the slice sets `features:
  "+mmx,+sse,+sse2,+fxsr"` and no `rustc-abi`.
- **`-Zbuild-std-features=compiler-builtins-mem` is required**: without
  it `memcpy`, `memmove`, `memset`, `memcmp` are undefined (a target
  with no libc must have them from `compiler_builtins`).
- **`std::rt::lang_start` is private in this nightly.**  The entry point
  calls the C `main` rustc generates for `fn main`, which is how the
  other no-crt targets start.
- **`fn main() -> i32` is not a thing**: `std` has no `Termination for
  i32` on any target.  The exit code is `std::process::exit`.
- **The entry must be the segment's first byte** (0x200028), and `.text`
  is 16-byte aligned: `_start` gets its own section, written in module
  assembly (`#[align]` is incompatible with `#[naked]`).
- **`/DISCARD/` of `.debug*` breaks the link** (a relocation into
  `__rustc_debug_gdb_scripts_section__`); they are non-alloc and
  `elf2aout` ignores them.
- **`RUSTFLAGS` reaches the host build scripts too** and fails them with
  a user linker script; `cargo rustc … -- -Clink-arg=…` passes it to the
  final crate only.
- **A kernel defect of the console path, found by the gate and not fixed
  here: `=` typed at rc's prompt does not reach the shell where it was
  typed.**  First seen as "a line sent at once arrives garbled" (31
  characters in one `send` reached rc as the token `=tatus`); typing
  slowly did not cure it, and the probe showed why (`run/tokens*.log`,
  `run/probe.log`, plan 09-01): `echo ab=cd` is the token `=b`,
  `echo exit=7` the token `=xit`, `echo xit=7` `=it`, `echo a=1` `=`,
  `echo "ab=cd"` `=ab`, `echo a=b=c` `=` — in one write and character by
  character at 30, 100 and 200 ms alike, so it is the character, not the
  speed.  The token is `=` followed by the word before it less its first
  character; what followed the `=` is gone.  Every other character tried
  through the same path arrives intact (`+ : , . - _ ! @ % *`, and `$`,
  `#`, `^`, `&`, which rc reads as its own syntax).  A line typed in one
  write with `=` inside single quotes (the large-memory gate's awk program)
  works.  With `rc -c 'echo ab=cd'` the inner rc says "line 2: token '=b'",
  as if a newline entered the word.  The mechanism is not established; the
  std gate keeps `=` out of what it types.
  *(Corrected 2026-12-01: rc's own grammar, not the console's — `rc -c
  'echo ab=cd'` fails the same way with the string arriving by argv, and
  `9 rc -Y` on a host answers the same error.  `09-01-SUMMARY.md`.)*
- **A program's read of the console returns 0 bytes at once** (the same
  plan's probe): `/bin/rhello read`, typed a line after, printed `read: 0
  bytes` before the line was consumed, and rc took the typed line as its
  next command (a bare `ab=cd` is an assignment to rc, so silence).  The
  gate's programs read nothing from the console; `STD-05`'s stdin and the
  suite's output capture (a thread-local, not the console) do not meet it
  either, but a program that reads its standard input through the console
  does: for plan 09-11 to establish on both architectures.
  *(Fixed 2026-12-01: the overlay's zero-byte stdin buffer, not the
  console; every `BufRead` method saw EOF at once.  `09-01-SUMMARY.md`.)*

### What building the committed shape taught (plan 09-01)

- **The overlay's unsafe policy is carried by the files' own attributes**,
  since the workspace lint cannot reach a `std` built by build-std: the
  syscall wrappers offer safe typed calls (slices, checked paths), the
  error table and the key table sit behind `std`'s own mutex, and only
  `raw`, `rt` and the allocator hold `unsafe` (16 blocks, 15 unsafe fns,
  2 unsafe impls; `UNSAFE-AUDIT.md`, "Userland delta").  D-08's `tls`
  floor was not needed; the allocator's took its place.
- **The assembler builds what the manifest names**: a `rust` entry with no
  `replaces` names an std build's artifact, and `cargo xtask image` builds
  it first (`image::std_programs`), so no gate script had to change.
- **`expect`'s braced block must start at the brace**: `expect { -re {…} {} … }`
  with a space after the brace is one glob pattern, never a match — three
  diagnostic drivers stalled on it before the `-d` log showed `match glob
  pattern " -re {% } …"`.  The gate drivers put the first pattern on the
  next line.
- **The console ends a line with CR CR LF**: a stage's regex wants `\r+\n`.
- **A pre-existing flake in the xtask suite**, met once in a run and
  reproduced at 1 in 480 runs of the lib test binary on four cores:
  `image::tests::a_second_bake_overwrites_the_creds_with_new_values` fails
  `spawn …/fake-authdomain-gen …: Text file busy`.  Not this plan's code;
  recorded in the summary.

### What the slice did not do

Threads (the `unsupported` backend: `spawn` returns
`UNSUPPORTED_PLATFORM`), time (`Instant::now` panics), files, the
network, pipes, processes, environment, the real per-thread TLS, and
nothing on aarch64.  Those are the phase.

## 2. The kernel's userland ABI as it stands

### 2.1 The syscall entry

x86_64 enters by `SYSCALL` (MSR-routed: LSTAR at `x86_64/src/main.rs:516`),
not `int 0x40` (no such gate; vectors ≥ 32 go to `dispatch_irq`,
`x86_64/src/trap.rs:839-847`).

- The contract, as the kernel states it — `x86_64/src/syscall.rs:1-7`:
  "the syscall number arrives in BP (`frame.bp` — the 6c RARG), arguments
  sit at user `SP+8` in 8-byte slots (SP+0 is the stub's return-address
  slot; the stub's spilled arg0 lands exactly at SP+8), and the result is
  written to `frame.ax` before the return tail's SYSRETQ carries it back
  to user AX."
- `syscallentry` (`x86_64/src/trap.rs:543-617`): `swapgs`, builds the
  frame, calls `syscall(number, frame)` (`:696-698`), then
  `syscallreturn` (`:641-683`) reloads BP from the frame — **BP holds the
  number on the way in and does not carry a callee-saved value through**;
  RCX and R11 are clobbered by the architecture.
- `sargs` (`x86_64/src/syscall.rs:268-276`): validates `[sp, sp+8+8*arity)`
  then reads slots at `8 + 8*i`; at most five arguments.
- Width rule (`x86_64/src/syscall.rs:257-267`): int-width arguments are
  stored by 6c with a 32-bit store and "handlers must likewise mask
  int-width args to 32 bits"; pointers and vlongs use the whole slot.
  `pread`/`pwrite`'s count is a 32-bit `long` (`:411`).
- Strings: `copy_user_str` → `UserString::copy_from`
  (`x86_64/src/usermem.rs:319-350`), a null pointer and an over-long
  string refused; the bound is `PATHMAX = 16 * 1024`
  (`port/src/namec.rs:53`).  Buffers are used in place through the
  process's page tables after validation and pinning
  (`x86_64/src/usermem.rs:175-197`); a user range must lie wholly inside
  one of text/data/bss/stack/tos (`x86_64/src/proc.rs:1784-1799`).
- Result and errors: the result goes to `frame.ax`
  (`x86_64/src/syscall.rs:218-245`); an error is `-1` with `errstr` set
  (`:285-288`); `errstr(buf, n)` copies at most `ERRMAX − 1 = 127` bytes,
  NUL-terminated (`:1820-1839`; `ERRMAX = 128` at `x86_64/src/proc.rs:169`).
  An unimplemented number is loud on the console — `syscall {n}
  unimplemented (pid …)` — and returns `-1` with "syscall not
  implemented" (`:228-230`).
- The 184-byte `Ureg` (`x86_64/src/dat.rs:43-95`, offsets pinned at
  `:101-115`) reaches userland only as the note handler's argument.

aarch64: `SVC`, "The WIRE syscall number is R0 (frame.x0), args sit at
user SP+8 in 8-byte slots, and the result is written back to frame.x0"
(`aarch64/src/trap.rs:671-677`); `sargs` reads from `frame.sp + 8`
(`aarch64/src/syscall.rs:235-247`).  Harvey's own statement of both is
`amd64/ABI.md:88-94` and `arm64/ABI.md:40-46` in the Harvey checkout
(`/home/req/code/harvey`, at the flake's pin `c697666ba`).

### 2.2 The syscall table

`static DISPATCH: [Option<Handler>; 55]` (`x86_64/src/syscall.rs:137-175`,
identical at `aarch64/src/syscall.rs:144-182`).  Numbers are Harvey's
(`sys/src/libc/9syscall/sys.h`).  35 armed, on both architectures:

| Armed (number) | Not armed (number) |
|---|---|
| bind 2, chdir 3, close 4, dup 5, alarm 6, exec 7, exits 8, open 14, sleep 17, rfork 19, pipe 21, create 22, fd2path 23, brk_ 24, remove 25, wstat 26/44, fwstat 27/45, notify 28, noted 29, rendezvous 34, unmount 35, semacquire 37, semrelease 38, seek 39, fversion 40, errstr 41, stat 42, fstat 43, mount 46, await 47, pread 50, pwrite 51, nsec 53 | SYSR1 0, _ERRSTR 1, _FSESSION 9, **fauth 10**, _FSTAT 11, **segbrk 12**, _MOUNT 13, _READ 15, OSEEK 16, _STAT 18, _WRITE 20, **segattach 30, segdetach 31, segfree 32, segflush 33**, **wait 36**, 48, 49, tsemacquire 52, nmount 54 |

- `wstat` and `fwstat` are armed and always refuse: "wstat: device does
  not implement wstat" (`x86_64/src/syscall.rs:1036-1038`).
- `nsec` (53) is armed and fails on x86_64: "nsec: no RTC"
  (`x86_64/src/syscall.rs:2056-2077`).  aarch64 answers from the PL031
  (`aarch64/src/platform/virt/rtc.rs:89-103`).
- No `postnote` syscall anywhere: a note is a write to
  `/proc/<pid>/note` (`port/src/devproc.rs:433-443`); no `dirread`
  (directory reads return stat(5) records); `sbrk` is a libc wrapper
  over `brk_`.
- **The lock (IG-D03) is enforced by tests, not a lint.**
  `cpu03_slots_carry_named_handlers` pins five slots `Some`
  (`x86_64/src/syscall.rs:2689-2697`);
  `other_loud_none_slots_stay_unarmed` pins slots 9, 10, 30, 31, 36
  `None` (`:2701-2708`); aarch64 has only the `Some` twin
  (`aarch64/src/syscall.rs:2805`).  `cargo xtask boot-test` fails any
  capture containing `unimplemented`, with one exemption — `syscall 10
  unimplemented` (`xtask/src/main.rs:1321-1370`).  Slots 32, 33, 52, 54
  and every unlisted number are pinned by nothing.
- The policy: `.planning/intel/constraints.md:27-30` (IG-D03),
  `.planning/REQUIREMENTS.md:236`, and Phase 6's D-12, which records
  `segattach` joining the table by the owner's decision
  (`.planning/phases/06-…/06-CONTEXT.md:177-181`).

### 2.3 exec, the address space, the first instruction

- **Format: Plan 9 a.out, no ELF.**  `x86_64/src/exec.rs:1` ("Plan 9
  a.out loader (amd64)"); `S_MAGIC_AMD64 = 0x8A97` (`:566`), aarch64
  `R_MAGIC_AARCH64 = 0x8C47` (`aarch64/src/exec.rs:42-51`).  The header
  is 40 big-endian bytes: eight u32 (magic, text, data, bss, syms, a
  vestigial entry, spsz, pcsz) and a u64 entry at 32..39
  (`parse_aout`, `x86_64/src/exec.rs:632-662`).  `text` counts the bytes
  after the header; the file must hold `40 + text + data + syms`
  (`read_aout`, `:220-238`).
- Layout (`x86_64/src/exec.rs:558-581`): the image maps from
  `TEXT_MAP_BASE = 0x200000` with the header included, so the entry is
  `INITTEXT = 0x200028`; data lands at the next 2 MiB boundary above
  `0x200028 + text`; `USTACKTOP = 0x0000_7fff_ffff_f000`,
  `USTKSIZE = 16 MiB`, `USTOP = USTACKTOP − USTKSIZE`.  aarch64:
  `0x10000`, entry `0x10028`, data on 64 KiB, `USTACKTOP =
  0x0000_8000_0000_0000` (`aarch64/src/exec.rs:33-51`, `:217`).
- Text, data and bss are demand-loaded at first touch; text is
  read-only, the rest `RW|NX` (`x86_64/src/exec.rs:273-277`,
  `x86_64/src/fault.rs:83-86`).
- **The first instruction** sees AX = the Tos address and SP on a
  `[argc u64][argv0 ptr]…[argvN ptr][nil]` block, the strings above it
  (`seed_user_pages`, `x86_64/src/exec.rs:330-389`;
  `seed_exec_entry`, `x86_64/src/dat.rs:170-183`).  **No envp, no
  auxv**: the environment is the `#e` device.  aarch64: `x0 = tos_va`
  (`aarch64/src/trap.rs:321-327`).
- Arguments: bounded by bytes on x86_64 — `EXEC_ARGS_BYTES` = the eager
  stack less the Tos (`x86_64/src/exec.rs:57`), about 256 KiB; aarch64
  still caps 32 arguments of 128 bytes in one seed page
  (`aarch64/src/syscall.rs:1491-1492`, `aarch64/src/exec.rs:568-578`).
  A mounted binary is staged whole, at most 16 MiB
  (`EXEC_STAGE_CAP`, `x86_64/src/syscall.rs:1337`).
- The break starts at the end of bss (`x86_64/src/syscall.rs:1168-1171`).
  `exec` clears OCEXEC descriptors and all note state; descriptors, the
  pid and the namespace survive (`x86_64/src/exec.rs:486-492`,
  `:529-533`).
- A Rust a.out had run before: the Phase 1 spike's 136-byte `no_std`
  probe on both architectures
  (`.planning/milestones/v3.0-phases/01-…/spikes/S6-FINDINGS.md`).

### 2.4 Memory

- `brk_(addr)` takes the new break absolutely (`sargs` one argument):
  below the heap base "brk: address below the heap base", above USTOP
  "brk: out of memory"; x86_64 maps the growth eagerly
  (`x86_64/src/syscall.rs:1157-1211`).  A shrink records the lower break
  and leaves pages mapped.  Under an RFMEM family every member's break
  moves together (`rfmem_brk_set`, `x86_64/src/proc.rs:1131`).
- `segbrk` (12), `segattach` (30), `segdetach` (31), `segfree` (32),
  `segflush` (33): all `None`.  No protection change, no fixed-address
  anonymous map, no guard pages.
  *Updated 2026-11-30 (plan 09-05, STD-K03):* `segattach`, `segdetach` and
  `segfree` are armed on both architectures (`9af4f47`, `fcb52eb`,
  `b263d7c`; 38 of the 55 slots), with the donor's classes and attributes,
  a hole search for `va` 0, `segfree` zero-filled at the next touch; a
  `shared` segment is shared whole at the fork (`9c8411e`); the gate is
  `/bin/segtest` (`270b887`).  `segbrk` and `segflush` stay `None`.  Two
  facts for the std's callers: `attr` and `len` are 32-bit on the wire
  (the floor's wrappers refuse more), and `SG_RONLY` is the segment's —
  a guarded stack is two segments (`09-05-SUMMARY.md`, Findings).
- The only shared memory is `rfork(RFMEM)`: data and bss pages are
  shared by physical page; stack, Tos and text are always private copies
  (`x86_64/src/proc.rs:3633-3637`).
- The stack: any unmapped page in the 16 MiB window below USTACKTOP gets
  a zeroed page at any distance below SP (`x86_64/src/fault.rs:165-167`);
  a fault on a mapped stack page is "unresolvable" and kills the process
  with the message `fault` (`:143-153`, `:454-476`).  A stack overflow
  overwrites silently until it leaves the window.

### 2.5 Processes, threads, notes

- **rfork flags** (`port/src/rfork.rs:27-41`): RFNAMEG 1<<0, RFENVG
  1<<1, RFFDG 1<<2, RFNOTEG 1<<3, RFPROC 1<<4, RFMEM 1<<5, RFNOWAIT
  1<<6, RFCNAMEG 1<<10, RFCENVG 1<<11, RFCFDG 1<<12, RFREND 1<<13,
  RFNOMNT 1<<14 (defined by Harvey, not implemented), RFNOLEGACY 1<<18
  (reserved).  Bits 19 to 21 are free.
- The supported mask is `RFPROC|RFMEM|RFFDG|RFNOWAIT|RFREND|RFNOTEG|RFNAMEG|RFCNAMEG|RFENVG|RFCENVG|RFCFDG`
  (`0x3c7f`, `x86_64/src/syscall.rs:95-105`), pinned by
  `rfork_reserved_bits_are_unsupported` (`:3198`).  Any other bit fails
  "rfork: unsupported flags" (`:1699-1701`).
- Semantics: the child is a full process; the descriptor group is
  copied (RFFDG), emptied (RFCFDG) or shared (neither)
  (`x86_64/src/proc.rs:3759-3766`); namespace and environment follow the
  same rule (`:3770-3786`); the child returns 0, the parent the pid
  (`:3808`).  `RFREND` splits the rendezvous group (`:3833-3837`).
- **Limits that bind a runtime**: `MAX_FDS = 32` per process
  (`x86_64/src/proc.rs:191`); `MAX_PROCS = 512` (`:178-179`), 2048 under
  `dev_churn` (`:186-187`), and — the documented deferral, in the
  kernel's own words (`:170-177`):

  > Slots are never REAPED this era (a Moribund husk pins its slot — the
  > documented exit-sweep deferral), so the table is a boot-session fork
  > BUDGET, not a concurrency bound … a long-lived shell still eventually
  > fills ANY fixed table.

  `new_user_proc` takes the first `None` slot and fails "proc: table
  full" (`:2200-2208`); `ProcGuard` is a raw pointer justified by "the
  table slots are never freed this era" (`:2212-2229`).  What an exit
  already sweeps: the descriptor, namespace, environment and rendezvous
  groups swap for shared singletons and the chans drop without 9P
  (`sweep_husk_payloads`, `:3144-3175`); the kernel stack and the root
  table are freed after the moribund hand-off (`reap_moribund`,
  `:1997-2008`).  What stays is the slot.
- **Waiting**: no `wait` syscall (36).  `await(buf, n)` (47) returns one
  record per exited child, `"<pid> 0 0 0 <msg>"`, the message `%q`-quoted
  only when needed, blocking mid-syscall until one arrives; with no
  children, "await: no children" (`sys_await`, `x86_64/src/syscall.rs`
  at `:1994` `quote_status`, `:2031-2042`).  Exit is `exits(msg)` (8),
  the message at most `ERRMAX − 1` bytes (`:2135-2157`); **there is no
  numeric status** — the slice showed the message is the channel
  (section 1).  An `RFNOWAIT` child posts no record (`:2210-2212`).
- Notes: the queue holds 8 (`NOTE_QUEUE_CAP`, `x86_64/src/proc.rs:213`);
  `notify(handler)` requires the handler inside the process's own text
  (`:456-479`); the handler is called as `void handler(void *ureg, char
  *msg)` with arg0 in BP on x86_64 (`:2283-2317`); `noted(action)` with
  NCONT, NDFLT, NSAVE, NRSTR (`:543-628`); a note with no handler kills
  the process (`:2274-2277`).
- `rendezvous(tag, val)` (34): a symmetric exchange — a sleeper waits on
  the tag, a caller takes its value and returns the sleeper's, or parks
  (`x86_64/src/syscall.rs:2083-2126`); the group's sleepers are a `Vec`
  with a linear scan (`port/src/rendez.rs:41-80`).  **A blocking
  rendezvous is not interruptible by a note.**
- `alarm(ms)` returns the previous remaining time, 10 ms resolution on
  x86_64 (`x86_64/src/syscall.rs:1945-1975`); `sleep(ms)` yields for
  `ms ≤ 0` and is note-interruptible (`-1`, "interrupted", `:1872-1929`).

### 2.6 Thread-local storage: none

- The only writes of `IA32_FS_BASE` in the kernel set it to 0, once per
  CPU (`x86_64/src/main.rs:487-494`, `:602-604`: "the user GS/FS bases
  are 0 on r9 — the closed syscall list").  `swtch` saves RBX, RBP,
  R12–R15, RSP and PC only (`x86_64/src/swtch.rs:65-85`); no switch
  touches FS or GS bases.  The 16-bit `fs`/`gs` selectors are reloaded
  as the flat user selector (`x86_64/src/trap.rs:588-589`, `:671-672`).
- User GS base must stay 0: the kernel tells kernel entry from user by
  the sign of `IA32_GS_BASE` (`.planning/phases/05-…/05-11-SUMMARY.md:103`),
  and `CR4.FSGSBASE` is not armed on the `warp64` path
  (`x86_64/src/l.S:248-256`).  `UNSAFE-AUDIT.md:489-490` records the
  same.
- aarch64: the kernel never reads or writes `TPIDR_EL0` (no occurrence in
  `aarch64/src`); `TPIDR_EL1` is its own per-CPU pointer.
- **So `#[thread_local]` cannot work today**: its lowering is `%fs:`-relative
  on x86_64, and the first access faults at a low address.
- **What does exist**: every process has a private Tos page at a fixed
  address.  x86_64: the top stack page `[USTACKTOP − 4096, USTACKTOP)`,
  mapped `RW|US|NX` as part of the stack segment
  (`x86_64/src/exec.rs:261-262`, `:331-332`); the 88-byte `Tos` sits at
  `(USTACKTOP − 88) & !0xf` (`seed_tos_va`, `:302-304`), zeroed, "r9
  never writes Tos fields" (`:35-38`); the argument strings grow down
  from under it (`:363-373`); **the eight bytes `[USTACKTOP − 8,
  USTACKTOP)` are written by nothing**.  aarch64: the Tos has "own page
  below the seed page" (`aarch64/src/exec.rs:33` region).  The stack
  segment (Tos included) is a private copy under `rfork`
  (`x86_64/src/proc.rs:3633-3637`) and is re-seeded by `exec`.
- Harvey's own thread-private API is library-level: `tprivalloc`,
  `tprivfree`, `tprivaddr` (`sys/include/thread.h:109-111` in the Harvey
  tree), `struct Tos` and `extern Tos *_tos` (`sys/include/tos.h:6-26`).

### 2.7 Files, descriptors, devices

- Descriptors: `MAX_FDS = 32`, a heap-backed `Vec<Option<Chan>>` per
  group (`port/src/fdgrp.rs:42-44`); 0, 1, 2 preopened on the console
  (`x86_64/src/proc.rs:1419-1424`).  `dup(old, new)` with `new == -1`
  takes the lowest free slot (`x86_64/src/syscall.rs:1501-1527`);
  `fd2path` (`:1661-1681`).
- `pipe(fd[2])` (`:1458-1496`): `fd[0]` reads what `fd[1]` writes;
  **4096 bytes per direction** (`PIPE_Q_CAP`, `port/src/devpipe.rs:73`).
- Open modes (`port/src/dat.rs:59-68`): OREAD, OWRITE, ORDWR, OEXEC,
  OTRUNC 16, OCEXEC 32, ORCLOSE 64, OEXCL 4096.  No append, no exclusive
  create bit beyond OEXCL; `DMDIR` is the only `DM*` bit defined.
- I/O is `pread`/`pwrite` only (`:50`, `:51`), offset `-1` meaning
  streaming; `seek(rv, fd, off, base)` writes its result through a
  pointer (`:1751-1816`).
- **There is no `Dir` struct in the kernel**: `stat`/`fstat` emit the
  stat(5) wire record through `StatWriter` (`port/src/dat.rs:323-364`) —
  41 fixed bytes then four u16-length-prefixed strings — with atime and
  mtime always 0 and uid, gid, muid always "glenda"
  (`port/src/devcons.rs:527-539`).  A std decodes it itself.
- `/proc/<pid>`: `args`, `ctl`, `note`, `status` (`port/src/devproc.rs:74-79`);
  `ctl` takes `pri N`, `private`, `noswap` (`:454-495`).  No `wait`,
  `mem`, `text`, `fd`, `ns`, `env`, `regs`.
- `#e` (`port/src/devenv.rs`): a flat per-group key/value store; value
  cap `MAXENVSIZE = 16300` (`:65`), name cap `PATHMAX` (`:71`); reads at
  or past the end return 0.  The kernel seeds `cputype`,
  `nobootprompt`, `readparts` and the bootconf pairs
  (`x86_64/src/main.rs:843-850`).
- `#c` (`port/src/devcons.rs:236-247`) — the whole list: `cons`,
  `null`, `user`, `hostowner`, `time`, `consctl`, `pid`, `random`,
  `urandom`, `sysstat`.  **Absent**: `bintime`, `sysname`, `swap`,
  `reboot` — "init: can't open #c/sysname" is in every boot.
- `#s` is the service registry (`port/src/devsrv.rs:1-27`), `#d` the
  descriptor device (`port/src/devdup.rs:1-39`), `#p` is `/proc`.  The
  registry of `#` devices is `port/src/namec.rs:82-128`.  `".."` is
  not handled by the walker (`port/src/namec.rs:266-267`).

### 2.8 9P and mounts

- User programs use plain syscalls; the kernel is the 9P client
  (`port/src/devmnt.rs:1-13`).  `sys_mount` takes a pipe or an `#D`
  (ssl) descriptor only; an auth descriptor other than `-1` is refused:
  "mount: auth fd unsupported this era (D-02)"
  (`x86_64/src/syscall.rs:871-894`).  `fauth` (10) is `None` by design.
- An RPC carries at most 4072 bytes of data (`TRANSPORT_MSG_CAP =
  PIPE_Q_CAP`, `port/src/devmnt.rs:133`, `:1069-1071`); larger I/O is
  chunked (`:1240-1252`).
- The root of every gate image is a user 9P server: Harvey `boot(8)`
  runs `paqfs` over `/rootfs.img`, posts `#s/boot`, mounts it at
  `/root` and binds it over `/` (`.planning`'s boot chain record and
  `/home/req/code/harvey/sys/src/9k/boot/boot.c:130-175`).
- There is no Rust 9P library in the tree for userland; a std needs
  none for ordinary file I/O.

### 2.9 `/net` from userland

`docs/devip-contract.md` is the contract; the code is `port/src/devip*`.

- `/net/tcp/clone` allocates a conversation and returns its **ctl**
  (`port/src/devip.rs:696-707`); reading ctl gives the conversation
  number (`:1181-1184`).
- ctl verbs (`port/src/devip/proto.rs:100-213`): `connect <ip>!<port>[!r]
  [<local>]` (blocks until established; refused; or a 120 s deadline,
  `:2112`, `:2227-2245`), `announce`, `bind`, `ttl`, `tos`, …; TCP adds
  `close`, `hangup`, `keepalive`; UDP adds `headers`.  **A ctl write is
  cut at 63 bytes** (`:104`).
- **Accept is an open, not a read**: `listen_open` requires Announced,
  blocks, and returns the new conversation's ctl (`port/src/devip.rs:746-845`);
  a read of `listen` falls to "devip: read of unknown file" (`:1160-1233`).
  The peer's address is read from the new conversation's `remote`.
- `local`/`remote` read `<ip>!<port>` (`port/src/devip/proto.rs:981-991`).
- UDP `headers` mode prefixes each datagram with a 52-byte header (16
  raddr, 16 laddr, 16 ifcaddr, 2 rport, 2 lport)
  (`port/src/devip/proto.rs:1101-1105`, `:1226-1270`).
- **IPv6 text is unbracketed** (`connect fec0::15!80`): the address is
  whatever precedes the first `!` (`port/src/devip.rs:301-304`); a
  bracketed `[fe80::1]!564` fails "bad ip address syntax".  **TCP over
  IPv6 is outgoing only** (`port/src/devip.rs:884-887`), and Phase 6's
  research found UDP and TCP over v6 rejected pending "08-06"
  (`.planning/phases/06-…/06-RESEARCH.md:308-313`).
- **No non-blocking I/O, no poll**: nothing in `devip` or `devpipe`
  answers a non-blocking read.  16 conversations per protocol
  (`port/src/devip/conv.rs:74`).  No kernel DNS; `/net/cs` and
  `/net/dns` are user services.

### 2.10 Time

- `#c/time` is a stored string: "r9 has NO RTC, so the semantics are
  accept-and-record-the-attempt" (`port/src/devcons.rs:218-231`), default
  `"1700000000\n"`.  `#c/bintime` exists nowhere (no occurrence in
  `port/src`, `x86_64/src`, `aarch64/src`, `xtask/src`).
- `nsec()` fails on x86_64 ("nsec: no RTC", `x86_64/src/syscall.rs:2059`)
  — "the seam is ready for one" (`:2054-2055`); aarch64 answers from the
  PL031 anchored to `CNTPCT_EL0`.
- `RDTSC` is unprivileged and the kernel never sets `CR4.TSD`
  (`x86_64/src/cpu.rs:316-321`); the kernel computes the TSC rate (and
  trusts CPUID leaf 0x16 only within one per cent of the PIT,
  `.planning/STATE.md:412-414`) but publishes it nowhere — the Tos is
  zeroed.
- Ticks: 100 Hz on x86_64 (`TICK_MS = 10`, `x86_64/src/platform/q35/timer.rs:38-46`),
  1000 Hz on aarch64.  aarch64 never programs `CNTKCTL_EL1`, so EL0
  reads of the counter trap (inferred from the absence).

## 3. What `std` needs and the kernel lacks

| `std` needs | Kernel today | Consequence | Decision |
|---|---|---|---|
| many processes per boot (every thread is one; libtest runs each test in one) | slots never reused: 512 (2048 churn) per boot | **prerequisite: the exit sweep** | Q-02 |
| a clock for `Instant` | `RDTSC` unprivileged, rate unpublished | calibrate in user space against `sleep`, or the kernel writes `tos->cyclefreq` | plan |
| a wall clock for `SystemTime` | none on x86_64; `nsec` fails; no `#c/bintime` | the RTC read (Phase 6's D-13) and `#c/bintime` come forward, or the clause waits | Q-05 |
| thread-private storage | no FS/GS base per process; a private Tos page | software TLS through the Tos page, or native TLS with a new syscall | Q-03 |
| thread stacks with guard pages | no protection change, no `segattach` | stacks from the shared heap; STD-04's wording amended | Q-04 |
| large buffers | the break grows to USTOP | no `segattach` needed; STD-06's wording amended | Q-04 |
| a numeric exit code | `exits(msg)` only | the code spelled in the message; `await` is the wait | Q-06 |
| I/O errors | `errstr` strings | interned; the kind read off the words (the slice's table) | plan |
| `read`/`write` without an offset | `pread`/`pwrite` with offset `-1` | none needed | — |
| two pipes drained at once | no poll, no non-blocking I/O | a thread per pipe | plan |
| a timed park (`wait_timeout`) | `rendezvous` not note-interruptible; `sleep` is | the wake is a note to the sleeper | plan |
| IPv6 dial and accept | unbracketed text; v6 rejected | dial forms in std; the live leg waits for Phase 6 | Q-05 |
| an environment | `#e`, per group | `rfork(RFENVG)` gives a child its own before `exec` | plan |
| descriptors beyond 32 | `MAX_FDS = 32` | raise when a gate needs it | plan |
| the program in an image | a `rust` manifest entry must `replaces` a Harvey file | the schema grows a new-path Rust member | Q-07 |

## 4. How `std` is built for a new OS in this nightly

Paths are under `<sysroot>/lib/rustlib/src/rust/library/` (`LIB`), the
`rust-src` component the toolchain file names.

### 4.1 The dispatch

- `LIB/std/src/sys/pal/mod.rs:6-67`: one `cfg_select!`; each arm is
  `mod X; pub use self::X::*;`; the last is `_ => { mod unsupported; … }`.
  No trait: the rest of `std` reaches the platform as `crate::sys::…`
  (`sys/mod.rs:33`).  The higher layers choose a backend the same way
  (`sys/fs/mod.rs:8-52`, `net/mod.rs`, `thread/mod.rs:1-122`,
  `time/mod.rs:1-53`, `io/mod.rs`, `sync/mod.rs`, `pipe`, `process`,
  `args`, `env`, `stdio`, `alloc`, `random`).
- **For an unlisted OS, four places have no arm at all** and `std` does
  not compile: `sys/alloc/mod.rs:71-110` (`System` gets no
  `GlobalAlloc`), `sys/io/error/mod.rs`, `sys/random/mod.rs:115`
  (`_ => {}`), and `sys/thread_local/key` (`sys/thread_local/mod.rs:143-200`,
  `_ => {}`).  Measured on the pristine sources: 20 errors, all in
  those four families (`build/pristine-errors.txt`).
- What `unsupported` gives: `init` and `cleanup` empty;
  `abort_internal` is `core::intrinsics::abort()`; `os::exit` aborts;
  `getpid` panics; `temp_dir` panics (`pal/unsupported/common.rs`,
  `os.rs`).  Threads: `Thread::new` returns `UNSUPPORTED_PLATFORM`,
  `sleep` panics (`sys/thread/unsupported.rs`).  Time: `Instant::now`
  panics.  `sys/sync` falls to `no_threads`: `Mutex::lock` asserts on
  re-lock.
- Small real backends to model on: `pal/vexos` (74 lines), `pal/motor`
  (48), `pal/zkvm` (36).

### 4.2 The target specification

- **An unknown `os` is accepted.**  The `Os` enum is built by
  `target_spec_enum!` with `other_variant = Other`, whose `from_str` is
  infallible — "an escape hatch" for out-of-tree backends
  (`rustc_target/src/spec/mod.rs:1960-2013`, `rustc_target/src/lib.rs:73-202`
  at the pinned commit `842bd5be2`).  So `"os": "r9"` gives
  `cfg(target_os = "r9")`; `Env`, `Abi` and `Arch` take unknown strings
  the same way; `PanicStrategy` does not.
- `unix` is only `target-family = "unix"`.  There is no `is_like_unix`
  and no `os-model` in the schema (`rustc -Zunstable-options --print
  target-spec-json-schema`).
- Fields that matter here: `panic-strategy` (`unwind`, `abort`,
  `immediate-abort`), `has-thread-local` (default false), `relocation-model`
  (default `Pic`), `code-model`, `linker-flavor`/`linker`, `pre-link-args`
  (keyed by linker flavor), `target-family`, `executables`,
  `position-independent-executables`, `metadata.{std,tier}`.
- **`std` is unstable for an unlisted OS**: `std/build.rs:66-75` emits
  `cfg(restricted_std)` for "os=none … JSON targets … any new targets
  not explicitly added", and `std/src/lib.rs:216-226` makes the crate
  `#![unstable(feature = "restricted_std")]`.  Every user crate writes
  `#![feature(restricted_std)]` — unless the overlay adds `r9` to that
  list.  Also for an unlisted OS: `env::consts::OS` and `FAMILY` are `""`
  (`sys/env_consts.rs:414-424`); the `libc` dependency builds empty; no
  unwinder is selected (`unwind/src/lib.rs:49-57`); backtrace capture and
  symbolisation are `noop`.
- Three built-in specs to read beside: `x86_64-unknown-none`
  (`-mmx,-sse,…,+soft-float`, `X86Softfloat`, panic abort, PIE, no
  std), `x86_64-unknown-redox` (unix, relibc, native TLS, unwind), and
  the Harvey-OS fork's 2020 `x86_64-unknown-harvey` (section 7).

### 4.3 Where cargo takes the sources from

`cargo/core/compiler/standard_lib.rs:219-250` at the pinned cargo
(`efcd9f586`): `detect_sysroot_src_path` returns
`$__CARGO_TESTS_ONLY_SRC_ROOT` if set, else
`<sysroot>/lib/rustlib/src/rust/library`, where the sysroot is what
`rustc --print sysroot` says.  `RUST_SRC_PATH` is not consulted;
`[build.build-dir]` is unrelated.  `--sysroot` changes the answer
(checked).  So a patched `std` is: a copy of `library/` with the overlay
applied, and one of those two pointers — what the slice does with
`__CARGO_TESTS_ONLY_SRC_ROOT`.

With `-Zbuild-std=std`, cargo builds `core`, `alloc`, `compiler_builtins`,
`panic_unwind` and `std` (and `test` for a test harness); `panic_abort`
must be named to be built.  `std`'s crates.io dependencies (`cfg-if`,
`hashbrown 0.16.1`, `rustc-demangle`, `libc 0.2.178`, `dlmalloc 0.2.10`
under its cfg, and the backtrace crates) come from the registry or a
vendor directory; the flake already vendors `./Cargo.lock` and rust-src's
`library/Cargo.lock` together for the sandboxed sysroot build
(`flake.nix:434-453`).  Useful feature: `backtrace-trace-only`.

Upstream's position on custom std sources: "unlikely to be on a path to
be stabilized for the foreseeable future"; the documented workaround is
the copied toolchain (`rust-lang/wg-cargo-std-aware#7`).

### 4.4 Threads without native TLS

- `cfg(target_thread_local)` is set by rustc from `has_thread_local`
  (`rustc_session/src/config/cfg.rs:297-299`; override
  `-Z has-thread-local`).  `std` picks: `no_threads` (wasm, uefi, zkvm,
  trusty, vexos), `native` (`#[thread_local]`), else **`os` — key-based**
  (`sys/thread_local/mod.rs:26-48`).
- Key-based needs a backend with `Key`, `create(dtor)`, `get`, `set`,
  `destroy` (`key/unix.rs:23-50` for the shape); destructors run when the
  system clears a slot and calls the dtor (`os.rs:240-262`);
  `guard::enable` arranges `rt::thread_cleanup` through two rounds
  (`guard/key.rs`).  **No arm exists for a new OS** — the slice adds one.
- In-tree precedent without a TLS register: Xous keeps a per-thread page
  in `$tp` and indexes it by key (`key/xous.rs:1-110`), with its own
  destructor list.
- `#[thread_local]` appears in `LIB` only behind gates; no
  `compile_error!` forces it.

### 4.5 Process spawning without `fork`/`posix_spawn`

No spawn trait: each backend defines a `Command` with inherent methods
and `sys/process/mod.rs:30-33` re-exports the lot.  The contract a new
backend fills (`sys/process/unsupported.rs:15-103` is the empty form):
`Command::new/arg/env_mut/cwd/stdin/stdout/stderr` and the getters;
`spawn(default, needs_stdin) -> io::Result<(Process, StdioPipes)>`;
`Process::{id, kill, wait, try_wait}`; `ExitStatus` (`code()`),
`ExitCode`, `Stdio`, `CommandArgs`, `ChildPipe`, `read_output` (or
`output()`; the default `output()` needs `pipe()` and `read_output`).
The unix path is `fork` + `execvp` (`sys/process/unix/unix.rs:55-165`).

### 4.6 Panic strategy and the test harness

- With `panic = "abort"`: `catch_unwind` never returns `Err` (34 tests
  are auto-ignored across `std`, `alloc`, `test`); no personality, no
  poisoning, no cleanup on abort — `process::abort()` is
  `sys::abort_internal()` and buffered stdout is not flushed.
- **libtest runs each test in a subprocess under abort**:
  `test_main_static_abort` (`test/src/lib.rs:194-233`) → `RunStrategy::SpawnPrimary`
  (`:381-385`) → `spawn_test_subprocess` (`:717-765`) runs
  `Command::new(args[0]).env("__RUST_TEST_INVOKE", test_name).output()`;
  the child exits `TR_OK = 50` (`test_result.rs:12-15`).  **On non-unix,
  non-windows targets libtest maps any exit code to `TrFailed`**
  (`test_result.rs:107-134`) — an overlay edit in `library/test` makes
  r9 count as having codes.  The escape hatch `--force-run-in-process`
  stops at the first failing test.
- Threads are assumed: every test runs in `thread::Builder::spawn`, even
  at `--test-threads=1` (`:630-646`); the scheduler needs `sync::mpsc`
  with `recv_timeout`, `Arc`, `Mutex`, `Instant`.  Output capture is a
  thread-local (`io/stdio.rs:21-26`).
- So the std test suite on r9 needs: threads, key TLS, `Instant`, argv,
  `/env`, `Command::output()` with two pipes drained at once, and the
  exit-code convention — and the exit sweep, or the harness exhausts the
  table in one run.

### 4.7 Redox, for contrast

Redox reaches `pal/unix` through `target-family = "unix"` and a Rust
libc, `relibc`, at link time (`LIB/std/Cargo.toml:35-38`; the spec's
`env: Env::Relibc`, `base/redox.rs:3-19`); it patches nothing in `std`
beyond `target_os = "redox"` arms for what relibc lacks.  That is the
price of the unix route: a libc with POSIX semantics over Plan 9
syscalls.

## 5. The toolchain, the workspace, the image pipeline

- **Toolchain**: `rust-toolchain.toml` names `nightly-2026-01-30` with
  `rustfmt`, `rust-src`, `clippy`, `llvm-tools` and three `*-none`
  targets; the flake takes it from that file and nowhere else
  (`flake.nix:29-33`).  Measured in the devshell: rustc 1.95.0-nightly
  (842bd5be2 2026-01-29), cargo 1.95.0-nightly (efcd9f586), LLVM 22.1.0,
  `rust-src` present (a symlink farm into a second store path),
  `rust-lld` and `llvm-objcopy` in `lib/rustlib/x86_64-unknown-linux-gnu/bin`.
  No `rustc-dev`.  `rustc --print target-list` (319) has no Plan 9
  target.
- **The kernels build** with `cargo build --target lib/<arch>-unknown-none-elf.json
  -Z build-std=core,alloc --config build.rustflags='…' --workspace
  --exclude xtask --exclude <other arches>` (`xtask/src/main.rs:458-486`,
  `xtask/src/config.rs:373-517`).  The spec's width fields are numbers.
- **A `std` crate must not be a workspace member**: `BuildStep` and
  `ClippyStep` sweep `--workspace` (`xtask/src/main.rs:471-473`,
  `:3752-3753`), which would compile it with the kernel's target spec
  and `-Zbuild-std=core,alloc`.  `TestStep` and `CheckStep` use explicit
  `--package` lists, so nothing would test it either.
- **Lint rules are path lists** (`xtask/src/lintcontract.rs`): R4, R6,
  R7 name `port`, `aarch64`, `x86_64`, `riscv64`, `crypto`, `ds`; R1 to
  R3 scan `ds/src` and `crypto/src`; R5 two files.  A new userland crate
  is scanned by none; the workspace lints apply only to crates that take
  `[lints] workspace = true`.
- **Images**: manifest schema 1 (`xtask/src/image.rs:14-51`,
  `:80-203`): `[[file]]` with `source = harvey | rust | generated |
  tree`; a `rust` entry **must name in `replaces` a file that exists in
  the Harvey tree** (`:379-403`, `:1399-1423`, "the rust entry must name
  the artifact it stands in for (HARN-05)") and must differ from its
  bytes.  No manifest uses `rust` today; `generated` knows two
  generators (`:77`).  The assembler stages `<image>.stage`, checks
  drift and provenance, runs `mkpaqfs -o <image>.paq <stage>`
  (`:1924-1997`), writes `.members`, hashes with host `sha256sum`.
  `cargo xtask qemu`/`gate` call `ensure_named_image`
  (`xtask/src/main.rs:4263-4282`).
- **The chain** (x86_64 `q35shell`, image `chain`): GRUB loads the
  kernel and `bootfs.paq` as module2; the kernel mounts the module as
  `devroot`, also raw at `/rootfs.img`; pid 1 is `/boot/boot`
  (`x86_64/src/main.rs:665-668`, `:889-930`); boot runs
  `/boot/paqfs`, posts `#s/boot`, mounts `/root`; `/amd64/init` runs
  `newns` on `/lib/namespace` and execs `/bin/rc`; binaries staged at
  `/amd64/bin/<name>` are `/bin/<name>`.
- **The Harvey tree**: binaries only, Plan 9 a.out (magic `00 00 8a 97`;
  `file(1)` says data), 188 in `amd64/bin`, 5049 files, 127 MiB, no
  `sys/src/libc`; sources are in `/home/req/code/harvey` at the flake's
  pin, with `sys/src/libc`, `sys/include/{libc,tos,a.out,thread}.h`,
  `sys/src/lib9p` and `amd64/ABI.md`.
- **`elf2aout` does not exist**: no file, no a.out code in `xtask/src`.
  The roadmap places it here (`xtask/src/elf2aout.rs`), Phase 15 runs
  it natively; the Phase 1 research noted it "must handle data/bss and
  real ELF segments" (`.planning/milestones/v3.0-phases/01-…/01-RESEARCH.md:342`).
- **CI**: `xtask.yml` (lint, five build jobs, `boot-test-x86-64`,
  `tests` = `cargo xtask test`, `test-aarch64-host` on an arm runner,
  `build-riscv64`); `gates.yml` (19 jobs, `nix run .#boot-r9-…`, all
  TCG on the runner, nix installed first).  A std gate is a new
  `gates.yml` job; its leg must be one any runner can back (the lesson
  of the large-memory job, `UNSAFE-AUDIT`'s knowledge base).
- **Vendoring**: the flake vendors two lockfiles; new crates.io
  dependencies need a committed lock update for the nix builds.

## 6. What the planning documents bind

Quoted in full by the research pass; the load-bearing lines:

- **STD-01 to STD-07** (`.planning/REQUIREMENTS.md:111-121`) — a.out by
  `xtask/src/elf2aout.rs`, no ELF loader; `std::fs` over 9P with
  `dirread(2)`, `0o777`, `DMDIR`, `DMAPPEND`, `DMEXCL`; `std::net` with
  IPv6 `[fe80::1]!564`; threads by `rfork(RFPROC|RFMEM|RFFDG)` with
  `segattach` stacks and guard pages, "TLS via `%gs` / `FS_BASE`",
  contended sleep on `rendezvous`; `rfork` plus `exec`, exit status from
  `#c/wait` or `/proc/<pid>/wait`, `pipe(2)` stdio, `/env/<name>` 1:1;
  `sbrk(2)` heap with large buffers via `segattach(2)`, `Instant` from
  calibrated `RDTSC`, `SystemTime` from `#c/bintime`; the suite under
  multi-CPU.
- **The roadmap** (`.planning/ROADMAP.md:193-203`): four success
  criteria (q35 only); "How `std` is built for the r9 target … is a
  planning decision"; `elf2aout` lands here; "Landing site
  `sys/src/libstd_r9/` does not exist at HEAD".  Phase 9 now runs before
  Phase 6 (`:195`, the owner, 2026-11-29); Phase 11 waits for it
  (`:227`); Phase 15 depends on it (`:290`).
- **IG-D04, locked** (`.planning/PROJECT.md:149`,
  `.planning/milestones/v3.0-phases/02-…/02-DECISION-TABLE.md:10`): "A
  full Rust `std` (`sys/src/libstd_r9/`) wraps Plan 9 syscalls and is
  sequenced as Milestone STD, after Milestone S and before Track P".
- **IG-D02, locked** (`PROJECT.md:156`): `a.out` is the sole executable
  format; linker ELF is converted in-tree.
- **IG-D03, locked amended** (`PROJECT.md:157`, `:195`): the syscall
  list is closed; "zero syscalls" for the extensions.  A lock changes
  only by owner decision, as a new dated row (`PROJECT.md:141`).
- **IG-L01** (`.planning/intel/constraints.md:185-188`): the module
  mapping — "a Platform Abstraction Layer on the closed syscall
  interface, no POSIX layer" — with `pal/{fs,net,thread,sync,process,alloc,time,env,io,stdio}.rs`.
  Its text names three things that are not true: `#c/rendezvous` (the
  syscall exists), TLS "set in `x86_64/src/mmu.rs`" (no such file), and
  `RFCKEY` (retired).  "Thread termination calls `exits(0)`" ends the
  process that calls it — which is the thread, each thread being a
  process; fine once stated.
- **The design text is non-normative in its listings** (AC-R01) and
  its `cmd/beacon` listings assumed an `r9_libc` that Phase 6's D-09
  replaced with `libstd_r9`.
- **`segattach` joins the table by Phase 6's D-12**
  (`.planning/phases/06-…/06-CONTEXT.md:177-181`), the phase after this
  one, while STD-04 and STD-06 need it now — if they need it (Q-04).
- **Harvey is read-only** (`PROJECT.md:75`); **no `no_std`-first rewrite**
  (`PROJECT.md:70`); **the golden invariant at every commit**
  (`PROJECT.md:29`); **RED pin, implementation, GREEN twice, pin
  advance** (`PROJECT.md:102`); **every new kernel boot gate at `-smp 2`
  on q35 and virt** (`REQUIREMENTS.md:60`).
- **Manifest rules** (HARN-04/05): a Rust artifact enters by the
  manifest, one entry per commit with the gate green; the default image
  stays all-Harvey.
- **Process**: pushes need approval; **`port/src` is diff-first again**
  (the Phase 5 waiver was "Phase 5 only", `STATE.md:583`); `x86_64/`,
  `aarch64/`, `xtask/` need no approval; no AI attribution.
- **Unsafe policy** has no rule for a userland crate: `port/`'s floor
  modules and `ds/`'s two are named, and nothing covers
  `sys/src/libstd_r9/`.
- **PROJECT.md has no dated row** for the 2026-11-29 decisions (the
  reorder, Phase 6's D-03; the IG-D03 amendment, D-12); its own lock
  rule requires one.

## 7. Prior art

- **No Rust `std` port to Plan 9, 9front or Harvey exists** that the
  search found: no target JSON, no fork with std or libc changes, no
  account of threads or TLS there.
- **Harvey-OS/rust, `harvey` branch** (2020-07-04, four commits, target
  specs only): `x86_64-unknown-harvey` with `os: "harvey"`,
  `target_family: "unix"`, `has_elf_tls: false` — the libc route, never
  finished; `Harvey-OS/apex` is its ANSI C runtime.
- **Redox**: the unix route with `relibc`; `redoxer` drives builds and
  runs in a VM; a fork of rust carries the target.
- **Theseus**: `os: "theseus"` (an unknown string, as here), but it
  builds only `core` and `alloc` by build-std and ports parts of `std`
  by hand in a `no_std` crate — the double rewrite IG section 9.1 exists
  to avoid.
- **Xous**: the key-based TLS precedent (4.4); **Hermit**: a Rust ABI
  crate (`hermit-abi`), native TLS, panic abort, no libc.
- **`rucc` / `rucc-plan9`**: a Rust-hosted C compiler building 9front —
  prior art for Rust tooling that emits Plan 9 objects, not for a std.
- Wikipedia's Plan 9 article: R9 "is a reimplementation of the Plan 9
  kernel on Rust (although there is no port of the Rust programming
  language compiler to Plan 9)".  After today there is a port of its
  runtime.

## 8. Verification infrastructure the phase can use

- `cargo xtask test` (explicit package lists; `TestStep`,
  `xtask/src/main.rs:3564-3726`); the lint contract before every cargo
  leg; `cargo xtask gate` (the golden gate to rio, `xtask/src/gate.rs`);
  `boot-test` with its capture scans; the `gates.yml` jobs and the
  expect drivers under `gates/x86_64/` (the Phase 1 spike's
  `q35shell-probe.expect` is the pattern the slice's driver copies).
- The `-smp 2` rule for new kernel boot gates.
- The host rules that outlive venues: a gate that asks the host for more
  than a boot measures it (the large-memory lesson).

## 9. Constraints that bind the plans

1. Phase 9 runs before Phase 6 and after Phase 5 (at its fourth stop,
   approval pending); factotum is the std's first consumer
   (`ROADMAP.md:152`, `:195`; Phase 6's D-03).
2. Its requirements are STD-01..07; each requirement maps to exactly one
   phase (`REQUIREMENTS.md:251`) — kernel work it needs must be named
   before it is planned (Q-02).
3. IG-D04, IG-D02, IG-D03 locked; a change is the owner's, as a dated row.
4. `a.out` only; `elf2aout` in `xtask`, here.
5. No `no_std`-first rewrite; no POSIX layer (IG-L01); Harvey read-only.
6. The golden invariant at every commit; the manifest rules; the
   default image stays all-Harvey.
7. `port/src` diff-first; `x86_64/`, `aarch64/`, `xtask/` free; pushes
   by approval; no AI attribution.
8. Every new kernel boot gate at `-smp 2` on q35 and virt.
9. A `std` crate outside the kernel's Cargo workspace.
10. The unsafe policy for a new userland crate is undecided (Q-08).

## 10. What must be built first, in the order that unblocks the most

1. **The committed shape of the slice**: the overlay under
   `sys/src/libstd_r9/`, the two target specs, the user linker scripts,
   `xtask/src/elf2aout.rs`, the xtask command that builds a program
   (overlay applied by nix to a copy of the pinned `rust-src`; build-std;
   convert), a gate that boots it (STD-01's RED pin first).
2. **The exit sweep** on both architectures — before any thread, since
   the first threaded gate would otherwise burn slots it never gets
   back.
3. **Threads and TLS**: the `rfork(RFPROC|RFMEM)` thread backend, stacks
   from the shared heap, the Tos-page pointer, the real key table with
   destructors, `join` through a packet and `rendezvous`.
4. **`sync`**: futex-shaped parking on `rendezvous`, the timed park
   through a note; `Mutex`, `RwLock`, `Condvar`, `Once`, `mpsc`.
5. **Time**: the TSC calibration (or `tos->cyclefreq`), `Instant`;
   `SystemTime` when the clock decision lands (Q-05).
6. **The filesystem**: `pread`/`pwrite`/`seek`/`stat`/`remove`/`create`
   over `stat(5)` records; `fs`, `io`, `path`, `ReadDir`.
7. **Processes and environment**: `rfork(RFFDG|RFENVG|RFNAMEG)` +
   `exec`, pipes, the exit-code convention, `await` (Q-06); `/env`.
8. **The network**: `/net/tcp` and `/net/udp` conversations as
   `TcpStream`, `TcpListener`, `UdpSocket` (accept as an open; the
   unbracketed dial text; a thread per blocked read where `std` needs
   concurrency).
9. **libtest on r9**: the `library/test` exit-code mapping, the suite's
   scope (Q-07), the aarch64 leg (Q-09).
10. **The manifest's new-path Rust member** and the gate image (Q-07).

## Appendix A — the slice's target

```json
{
  "llvm-target": "x86_64-unknown-none-elf",
  "data-layout": "e-m:e-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-f80:128-n8:16:32:64-S128",
  "linker-flavor": "ld.lld",
  "linker": "rust-lld",
  "target-endian": "little",
  "target-pointer-width": 64,
  "target-c-int-width": 32,
  "arch": "x86_64",
  "os": "r9",
  "executables": true,
  "relocation-model": "static",
  "panic-strategy": "abort",
  "has-thread-local": false,
  "pre-link-args": { "ld.lld": ["-nostdlib"] },
  "features": "+mmx,+sse,+sse2,+fxsr"
}
```

## Appendix B — where the scratch is

`target/ap-debug/research-09/`: `build/x86_64-unknown-r9.json`,
`build/pristine-errors.txt` (the 20 errors of the unmodified `std`),
`build/hello/` (the program and `r9-user.ld`), `build/elf2aout.py`,
`build/hello.aout`, `build/hello7.aout`, `overlay/` (`apply.py`,
`files/`), `lib/` (the overlaid copy), `target/` (the build),
`run/harvey/` (the scratch tree), `run/console-hello.log`,
`run/console-exit.log`, and the two drivers.  `git status` is clean:
none of it is tracked.
